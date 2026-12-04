import AppKit
import QuasarCore

/// Captures keyboard/mouse `NSEvent`s on the play surface and forwards them to the Rust
/// `MediaSession` as `FfiInputEvent`s (`input.md`).
///
/// The macOS-virtual-keycode → **Linux evdev keycode** mapping lives in the **core**
/// (`crate::keymap`, exposed as `evdevFromMacosKeycode`) — a single, unit-tested, injective table
/// shared by every shell, rather than a per-shell copy that drifts. Mouse buttons use the `BTN_*`
/// input codes below. The core serializes the already-mapped event to wire JSON.
///
/// Mouse motion is sent as relative deltas (`mouseMoveRelative`) since the play surface is a
/// pointer-locked-style remote desktop; buttons + scroll + keys complete the set. The keymap below
/// covers the common gaming/desktop keys; it is deliberately a plain table so adding keys is a
/// one-line change.
///
/// **Relative-mouse sub-pixel motion (input-jitter fix, 2026-06):** `NSEvent.deltaX/deltaY` are
/// point floats, scaled to stream pixels (`pointToStreamScale`) and forwarded to the core **unrounded** so the host-side fractional
/// accumulator (`split_integer` on the agent) can recover the long-run sum. Per-message
/// `rounded()` quantizes inconsistently (0.4+0.4+0.4 → 0+0+0) and was a secondary steppiness source.
/// The optional `seq`/`tc` fields on `mm` are stamped only when `Settings.inputTraceEnabled` is on
/// (mirrors the web `?itrace=1` → `INPUT_TRACE` pattern); they are observational and ignored by the
/// host unless it has `QUASAR_INPUT_TRACE=1`.
final class InputCapture {
    /// The session events are forwarded to (set when play starts). Weak-ish via a closure so the
    /// capture object does not retain the session graph.
    var send: ((FfiInputEvent) -> Void)?

    /// Whether to stamp `seq`/`tc` on relative-mouse events for input-jitter correlation. Driven
    /// from `Settings.inputTraceEnabled` so the operator can toggle it at runtime without a relaunch.
    var inputTraceEnabled: Bool = false

    /// Reports one capture event to the core and returns its decision (P06-040). The core owns the
    /// capture lifecycle — engage, Escape, the release chord, focus loss, HUD summon — and sends
    /// the held-input release itself; this object only renders the outcome. `nil` (or a `nil`
    /// result) when no player is bound, which renders as released.
    var reportCapture: ((FfiCaptureEvent) -> FfiCaptureOutcome?)?

    /// Whether input capture is active, as the core last decided. A mirror for rendering and for
    /// the event monitor's gate, never an independent copy: it changes only in `apply(_:)`.
    private(set) var isCaptured: Bool = false

    /// Whether the system cursor is currently dissociated and hidden (the core's `pointerLocked`).
    /// Tracked separately so `NSCursor.hide()`/`unhide()` stay balanced.
    private var pointerLocked = false

    /// Notified whenever capture state changes. The play controller binds this to a `@Published`
    /// property so SwiftUI re-renders the controls bar when capture is released.
    var onCaptureChange: ((Bool) -> Void)?
    /// Notified whenever the core has just released everything the host believed was held, so
    /// the owner can clear its own de-duplication state (the gamepad's last-sent snapshot). The
    /// release itself is already on the wire.
    var onHeldInputReleased: (() -> Void)?

    /// UI-parity item 3: ⌃⌥⇧Q/⌃⌥⇧Z/⇧S while captured, fired from the same capture-time monitor
    /// that already owns Escape below -- "the host never sees the chord" means these have to be
    /// intercepted here, before `handle(_:)` ever gets a chance to forward the keystroke, not
    /// bounced off a SwiftUI shortcut that would never see a captured key in the first place.
    /// `SessionShelf` wires all three from `wireChordCallbacks()`. `onSummonChordTriggered` fires
    /// AFTER the core has already released capture, and only when it says to open the HUD
    /// (mirroring the mock's own `if(captured)setCapture(false);openShelf(tab);` ordering);
    /// `onReleaseChordTriggered` fires AFTER the release, for callers with nothing left to do but
    /// an announcement;
    /// `onPerformanceChordTriggered` does not touch capture at all -- ⇧S only opens a tab.
    var onSummonChordTriggered: (() -> Void)?
    var onReleaseChordTriggered: (() -> Void)?
    var onPerformanceChordTriggered: (() -> Void)?

    private var applicationResignObserver: NSObjectProtocol?
    private var windowResignObserver: NSObjectProtocol?

    /// The play surface view, kept for uncaptured absolute-mouse coordinate conversion. Weak so
    /// the capture object never retains the view tree.
    private weak var surfaceView: NSView?

    /// Attach local event monitors scoped to `view`'s window. Returns immediately; monitors live
    /// until `detach()`.
    func attach(to view: NSView) {
        surfaceView = view
        capsLockEngaged = NSEvent.modifierFlags.contains(.capsLock)
        // A local monitor sees events headed for this app; we forward the ones over our view.
        monitor = NSEvent.addLocalMonitorForEvents(matching: [
            .keyDown, .keyUp,
            .flagsChanged,
            .mouseMoved, .leftMouseDragged, .rightMouseDragged, .otherMouseDragged,
            .leftMouseDown, .leftMouseUp,
            .rightMouseDown, .rightMouseUp,
            .otherMouseDown, .otherMouseUp,
            .scrollWheel,
        ]) { [weak self] event in
            guard let self else { return event }
            // Mouse-button events are swallowed (return nil) once forwarded, so a captured
            // right/middle/side click cannot ALSO act on the local Mac -- `handle(_:)` returns
            // `true` only for the button down/up cases, and only once capture actually gated
            // the send (uncaptured clicks pass through untouched, same as before). This was the
            // right-click bug: `rightMouseDown`/`otherMouseDown` were already mapped and
            // forwarded (BTN_RIGHT/BTN_MIDDLE/BTN_SIDE/BTN_EXTRA below), but the monitor always
            // returned `event`, so AppKit's default local handling for the secondary/other
            // button ran too -- left-button had no such default handling, so only right/middle
            // ever looked "not captured" to the operator.
            //
            // While captured, the release chords are checked first, so they never reach the game.
            // Captured keyDown/keyUp are then consumed too: they belong to the host, and letting
            // them on into the responder chain, where nothing handles them, made AppKit play the
            // "invalid input" beep on every keystroke. flagsChanged passes through (it never beeps).
            if self.isCaptured, event.type == .keyDown, self.handleCaptureChord(event) {
                return nil
            }
            // Escape is reported to the core, which decides whether it releases. This shell
            // engages with keyboard lock, so the answer is "forward it to the game" (owner,
            // 2026-09-07) and `handle` below sends it like any other key.
            if self.isCaptured, event.type == .keyDown, event.keyCode == Self.escapeKeyCode,
               !event.isARepeat, self.reportAndApply(.escape)?.consumed == true {
                return nil
            }
            let consumed = self.handle(event)
            if consumed { return nil }
            if self.isCaptured, event.type == .keyDown || event.type == .keyUp { return nil }
            return event
        }
        applicationResignObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didResignActiveNotification,
            object: NSApp,
            queue: .main
        ) { [weak self] _ in
            self?.suspend()
        }
        windowResignObserver = NotificationCenter.default.addObserver(
            forName: NSWindow.didResignKeyNotification,
            object: nil,
            queue: .main
        ) { [weak self] notification in
            guard let self,
                  let window = notification.object as? NSWindow,
                  window === self.surfaceView?.window
            else { return }
            self.suspend()
        }
    }

    /// Report focus loss (or the play surface leaving playback) while retaining the event monitor,
    /// so input can resume without rebuilding the play view. The core releases capture and, while
    /// a stream is live, sends a key-up for every held key and a zeroed `gp` for each pad before
    /// this returns. Outside playback it sends nothing: the exit path already released.
    func suspend() {
        reportAndApply(.focusLost)
    }

    /// Remove the event monitor (call when leaving the play screen).
    func detach() {
        suspend()
        if let monitor { NSEvent.removeMonitor(monitor) }
        monitor = nil
        if let observer = applicationResignObserver {
            NotificationCenter.default.removeObserver(observer)
        }
        if let observer = windowResignObserver {
            NotificationCenter.default.removeObserver(observer)
        }
        applicationResignObserver = nil
        windowResignObserver = nil
        surfaceView = nil
        // Reset the per-session seq counter so a new play session starts clean.
        mmSeq = 0
    }

    private var monitor: Any?

    /// Keys and buttons whose press was forwarded but whose release has not yet been observed.
    /// The sets make teardown deterministic even when macOS removes the view/window before it
    /// delivers the corresponding keyUp/mouseUp event.
    private var heldKeys: Set<UInt32> = []
    private var heldMouseButtons: Set<UInt32> = []
    /// De-duplication state for modifier-only keys, driven by `flagsChanged` (SH-02) — see
    /// `ModifierKeyTracker`'s doc comment for why direction comes from the live
    /// `event.modifierFlags` bit rather than toggled membership.
    private var modifiers = ModifierKeyTracker()
    /// Last observed Caps Lock engaged (`.capsLock`) bit — see `handleFlagsChanged`'s doc comment
    /// for why this collapses a hardware/OS combination that delivers two `flagsChanged` events
    /// per physical toggle into exactly one make+break tap. Seeded from the live system state in
    /// `attach(to:)` so a Caps-Lock-already-engaged-at-launch state doesn't read as a bogus first
    /// transition.
    private var capsLockEngaged = false

    /// Per-session monotonic `mm` counter for the `seq` instrumentation field (wraps u32).
    private var mmSeq: UInt32 = 0

    /// Translate one `NSEvent` and forward it.
    ///
    /// Gated on `InputForwardingPolicy.shouldForward(captured:)` (pure, unit-tested): while
    /// capture is released -- Escape, focus loss, window deactivation, session end/takeover --
    /// nothing here reaches `send`. This used to be the leak: only `mouseMoved`'s uncaptured
    /// branch checked `isCaptured` (to choose relative vs. absolute motion), so every OTHER event
    /// kind -- keys, mouse buttons, scroll, and the uncaptured absolute mouse position itself --
    /// kept reaching the host after Escape released capture, because the local UI became
    /// interactive again but this monitor never stopped forwarding what it saw over the play
    /// surface. `core/src/player.rs`'s `InputSink::send` enforces the same rule a second time from
    /// `capture_active`, so a caller that skipped this guard still could not get through.
    ///
    /// - Returns: `true` when the caller's local monitor should swallow the event (return
    ///   `nil`) instead of letting AppKit dispatch it locally on top of forwarding it to the
    ///   host. Only mouse-button down/up is consumed: AppKit's default local handling for an
    ///   unclaimed right/middle/side click has visible local effects that a left click's default
    ///   handling does not, which is exactly why only right/middle looked "not captured" even
    ///   though `handle` already forwarded them. Captured keys are consumed by the monitor in
    ///   `attach(to:)` instead (after the release chords are checked); motion, scroll and
    ///   modifier events pass through. Escape forwards to the game like any other key.
    @discardableResult
    private func handle(_ event: NSEvent) -> Bool {
        guard let send else { return false }
        guard InputForwardingPolicy.shouldForward(captured: isCaptured) else { return false }
        switch event.type {
        case .keyDown:
            // Auto-repeat is dropped, not forwarded: `input.md`'s `k` message is a bare
            // press/release pair (`code`, `pressed`) — there is no repeat message, and the
            // "Host-side mapping" section sends `k` straight to `keyboard_input(code, pressed)`
            // on the compositor. The compositor owns key-repeat (its own XKB repeat-rate state
            // machine, driven by the held-down state), exactly as it would for a real evdev
            // keyboard with no client involved. Forwarding macOS's repeat cadence here would
            // fight the host's own repeat instead of the plain make/break model `input.md`
            // specifies (SH-09).
            if event.isARepeat { return false }
            if let code = evdevFromMacosKeycode(keycode: event.keyCode) {
                send(.key(code: code, pressed: true))
                heldKeys.insert(code)
            }
        case .keyUp:
            if let code = evdevFromMacosKeycode(keycode: event.keyCode) {
                send(.key(code: code, pressed: false))
                heldKeys.remove(code)
            }
        case .flagsChanged:
            handleFlagsChanged(event, send: send)
        case .mouseMoved, .leftMouseDragged, .rightMouseDragged, .otherMouseDragged:
            // The `handle` guard above already requires `isCaptured` before any branch is
            // reached, so this is always the captured (pointer-lock-equivalent) case: relative
            // motion in device pixels, forwarded UNROUNDED so the host-side fractional
            // accumulator recovers sub-pixel motion (per-message round() quantizes; see class
            // docs). NSEvent deltaY is +down on screen; the host's convention also treats +Y as
            // down (top-left origin), so pass through directly.
            //
            // There used to be an uncaptured branch here sending **absolute** normalized
            // position (`ma`) so the streamed cursor tracked the visible system cursor. It is
            // gone: `input_capture_active`/`InputForwardingPolicy` now require capture for any
            // keyboard/mouse forwarding at all, uncaptured `ma` included -- see `handle`'s doc
            // comment.
            // NSEvent deltas are in points; the host moves its cursor in stream pixels. Unscaled,
            // a 2560x1440 stream shown in a 1280x720-point window moved the remote cursor half as
            // far across the picture as the Mac's own cursor would ("feels slower than the OS").
            let scale = self.pointToStreamScale()
            let dx = Double(event.deltaX) * scale
            let dy = Double(event.deltaY) * scale
            if dx != 0 || dy != 0 {
                if inputTraceEnabled {
                    mmSeq &+= 1
                    let tc = Self.clientMonotonicMs()
                    send(.mouseMoveRelative(dx: dx, dy: dy, seq: mmSeq, tc: tc))
                } else {
                    send(.mouseMoveRelative(dx: dx, dy: dy))
                }
            }
        case .leftMouseDown:
            send(.mouseButton(button: Self.btnLeft, pressed: true))
            heldMouseButtons.insert(Self.btnLeft)
            return true
        case .leftMouseUp:
            send(.mouseButton(button: Self.btnLeft, pressed: false))
            heldMouseButtons.remove(Self.btnLeft)
            return true
        case .rightMouseDown:
            send(.mouseButton(button: Self.btnRight, pressed: true))
            heldMouseButtons.insert(Self.btnRight)
            return true
        case .rightMouseUp:
            send(.mouseButton(button: Self.btnRight, pressed: false))
            heldMouseButtons.remove(Self.btnRight)
            return true
        case .otherMouseDown:
            if let button = Self.btnCode(forButtonNumber: event.buttonNumber) {
                send(.mouseButton(button: button, pressed: true))
                heldMouseButtons.insert(button)
            }
            // Consumed even when `buttonNumber` maps to no code (see `btnCode`'s doc comment):
            // a button macOS delivered but `input.md` has no slot for still should not fall
            // through to AppKit's default local handling while captured.
            return true
        case .otherMouseUp:
            if let button = Self.btnCode(forButtonNumber: event.buttonNumber) {
                send(.mouseButton(button: button, pressed: false))
                heldMouseButtons.remove(button)
            }
            return true
        case .scrollWheel:
            // High-resolution wheel units; sign matches the host (positive = up/right). The
            // macOS -> wire scaling lives in the core (NCR-19/POL-15): a raw NSEvent delta is in
            // lines or points, and the host reads 120 units as one legacy tick, so forwarding it
            // unscaled scrolls ~120x too slowly. Fractional values are kept deliberately - the
            // host accumulates them.
            let precise = event.hasPreciseScrollingDeltas
            let sx = scrollUnitsFromMacos(delta: event.scrollingDeltaX, hasPreciseDeltas: precise)
            let sy = scrollUnitsFromMacos(delta: event.scrollingDeltaY, hasPreciseDeltas: precise)
            if sx != 0 || sy != 0 {
                send(.scroll(dx: sx, dy: sy))
            }
        default:
            break
        }
        return false
    }

    /// macOS virtual keycode for Caps Lock (`kVK_CapsLock`).
    private static let capsLockKeyCode: UInt16 = 0x39

    /// Device-DEPENDENT modifier bits — the undocumented but long-stable `NX_DEVICE*KEYMASK`
    /// constants from `IOLLEvent.h`, present in the low bits of `NSEvent.modifierFlags.rawValue`
    /// — that identify one SPECIFIC physical key, unlike the device-INDEPENDENT `.shift`/
    /// `.control`/`.option`/`.command` flags (`NSEvent.ModifierFlags`), which are the OR of both
    /// keys in a pair.
    ///
    /// PR #84 second review: the first fix here read the aggregate `.shift` (etc.) bit, which
    /// fixed the original stuck-modifier-after-focus-loss bug but reintroduced a narrower one —
    /// holding both Shift keys and releasing only one leaves the aggregate bit set (the other
    /// Shift is still down), so no release was ever emitted for the released key, leaving it
    /// "stuck" until the next focus loss/suspend. The device-dependent bit below is specific to
    /// the exact physical key, so it reports that key's own up/down state regardless of its
    /// pair's state — no such gap.
    ///
    /// Returns `0` for a non-modifier key (or Caps Lock, handled separately — see
    /// `handleFlagsChanged` — since its bit means lock-engaged, not key-held).
    private static func deviceModifierMask(forKeyCode keyCode: UInt16) -> UInt {
        switch keyCode {
        case 0x38: return 0x02     // NX_DEVICELSHIFTKEYMASK
        case 0x3C: return 0x04     // NX_DEVICERSHIFTKEYMASK
        case 0x3B: return 0x01     // NX_DEVICELCTLKEYMASK
        case 0x3E: return 0x2000   // NX_DEVICERCTLKEYMASK
        case 0x3A: return 0x20     // NX_DEVICELALTKEYMASK
        case 0x3D: return 0x40     // NX_DEVICERALTKEYMASK
        case 0x37: return 0x08     // NX_DEVICELCMDKEYMASK
        case 0x36: return 0x10     // NX_DEVICERCMDKEYMASK
        default: return 0
        }
    }

    /// Handle one `flagsChanged` event (SH-02): modifier-only keys never produce keyDown/keyUp.
    private func handleFlagsChanged(_ event: NSEvent, send: (FfiInputEvent) -> Void) {
        guard let code = evdevFromMacosKeycode(keycode: event.keyCode) else { return }

        // Caps Lock is a lock, not a held key: it toggles the host's lock state, and macOS does
        // not guarantee exactly one flagsChanged per physical toggle — some hardware/OS
        // combinations deliver two flagsChanged events (e.g. a "hold to engage" gesture firing
        // once on the initial press and again on release) that both report the SAME resulting
        // `.capsLock` bit, not a press/release pair. Emitting a tap for every such event would
        // send two make+break pairs for one physical toggle, and two taps on the host round-trips
        // its own lock state back to where it started — so `capsLockEngaged` remembers the last
        // observed bit and a tap is emitted only when it actually changes.
        if event.keyCode == Self.capsLockKeyCode {
            let engaged = event.modifierFlags.contains(.capsLock)
            guard engaged != capsLockEngaged else { return }
            capsLockEngaged = engaged
            send(.key(code: code, pressed: true))
            send(.key(code: code, pressed: false))
            return
        }

        let mask = Self.deviceModifierMask(forKeyCode: event.keyCode)
        guard mask != 0 else { return }
        // The live device-specific bit, not remembered toggle state — see `ModifierKeyTracker`'s
        // doc comment for why not toggling: a local event monitor can miss the flagsChanged that
        // would normally pair a press with its release (e.g. a modifier held while Photon was not
        // key, released after focus returns), and toggling remembered state on every flagsChanged
        // reads that lone event as another press instead of the release it actually is.
        let pressed = (event.modifierFlags.rawValue & mask) != 0
        guard let direction = modifiers.update(code: code, pressed: pressed) else { return }
        send(.key(code: code, pressed: direction))
        if direction {
            heldKeys.insert(code)
        } else {
            heldKeys.remove(code)
        }
    }

    /// Forget what this capture believes is held, **without sending anything**.
    ///
    /// The release burst itself is the core's, sent when it releases capture (POL-13, P06-040): it
    /// tracks every event that actually reached the wire — keys, mouse buttons and pads alike — releases them in a
    /// deterministic order, and retains anything whose release failed so the next attempt can
    /// finish the job. A second release path here would race that one and could not see the pads.
    ///
    /// Local state still has to be cleared. `heldKeys` and `modifiers` drive this file's own
    /// de-duplication: without the reset, `handleFlagsChanged` would suppress the next genuinely
    /// new press as an apparent duplicate of state the host no longer has (SH-02).
    private func forgetHeldInputs() {
        heldKeys.removeAll()
        heldMouseButtons.removeAll()
        modifiers.reset()
    }

    /// Client monotonic time in milliseconds (f64), matching the `ping`/`pong` `tc` clock so the
    /// agent can correlate `mm` send timing with clock-sync RTT. `ProcessInfo.systemUptime` is
    /// monotonic (mach_absolute_time-backed) and unaffected by wall-clock jumps — the same kind
    /// of clock the browser exposes as `performance.now()`.
    private static func clientMonotonicMs() -> Double {
        return ProcessInfo.processInfo.systemUptime * 1000.0
    }

    // --- Capture (pointer-lock-equivalent) ------------------------------------------------
    // The web client hides the system cursor + locks the pointer via the Pointer Lock API; the
    // native equivalent dissociates the mouse from the system cursor (`CGAssociate…(false)`) and
    // hides the system cursor (`NSCursor.hide()`). The streamed app's cursor is the only one the
    // operator sees, so the macOS-acceleration-vs-streamed-sensitivity drift is invisible, and
    // `NSEvent.deltaX/deltaY` keep arriving even past screen edges so relative motion never
    // clips. Chords release capture; `detach()` also restores on teardown.
    //
    // P06-040: whether capture is engaged is the core's decision, not this object's. Every entry
    // point below reports an event (`reportAndApply`) and renders what came back (`apply`).
    // Escape belongs to the GAME while captured (user, 2026-09-07: "for the desktop client it
    // should go back to the control alt shift Z as being the only option to release input
    // capture"), which this shell tells the core by engaging with `keyboardLock: true`.

    /// The macOS engage: the cursor is hidden and locked, and Escape reaches the game.
    private static let engageEvent = FfiCaptureEvent.engage(pointerLock: true, keyboardLock: true)
    /// macOS virtual keycode for Escape (`kVK_Escape`).
    private static let escapeKeyCode: UInt16 = 53

    /// Ask the core to capture: auto-capture when playback starts, the capture button, and a
    /// click on the video (#214). Ignored by the core outside playback.
    func enterCapture() {
        reportAndApply(Self.engageEvent)
    }

    /// The deliberate release: ⌃⌥⇧Z, or the capture button while captured. The core sends a
    /// key-up for every held key and a zeroed `gp` for each pad before this returns.
    func releaseCapture() {
        reportAndApply(.deliberateRelease)
    }

    /// Summon the HUD (⌃⌥⇧Q, or the controller chord). The core releases capture and what is held;
    /// `onSummonChordTriggered` then opens the shelf when the core says to.
    func summonHud() {
        let outcome = reportAndApply(.summonHud)
        if outcome?.openHud ?? true {
            onSummonChordTriggered?()
        }
    }

    /// Report one event to the core and render its decision. With no player bound, renders
    /// released, so a teardown can never leave the cursor hidden.
    @discardableResult
    private func reportAndApply(_ event: FfiCaptureEvent) -> FfiCaptureOutcome? {
        let outcome = reportCapture?(event)
        apply(outcome ?? FfiCaptureOutcome(
            state: .released, consumed: false, openHud: false, releaseHeld: false
        ))
        return outcome
    }

    /// Render one outcome: lock or free the pointer, clear local de-duplication state when the
    /// core released what was held, and publish the captured bit.
    private func apply(_ outcome: FfiCaptureOutcome) {
        let captured = outcome.state != .released
        if outcome.releaseHeld || (isCaptured && !captured) {
            forgetHeldInputs()
        }
        if outcome.releaseHeld {
            onHeldInputReleased?()
        }
        let wantsLock = outcome.state == .pointerLocked
        if wantsLock != pointerLocked {
            pointerLocked = wantsLock
            if wantsLock {
                // Dissociate: mouse motion no longer moves the system cursor (so it can't drift
                // from the streamed cursor), but `deltaX/deltaY` keep flowing to our monitor.
                CGAssociateMouseAndMouseCursorPosition(0) // 0 = dissociate (boolean_t)
                NSCursor.hide()
                prepareSurfaceForCapture()
            } else {
                CGAssociateMouseAndMouseCursorPosition(1) // 1 = reassociate (boolean_t)
                NSCursor.unhide()
            }
        }
        if captured != isCaptured {
            isCaptured = captured
            onCaptureChange?(captured)
        }
    }

    /// The release chords while captured. Returns `true` when `event` was one (and has been acted
    /// on), so the caller consumes it instead of forwarding it to the host.
    ///
    /// UI-parity item 3: ⌃⌥⇧Q summons the shelf, ⌃⌥⇧Z releases capture, ⇧S opens the performance
    /// tab. The chords are recognised here, in the main monitor, before a captured keystroke can
    /// be forwarded; what they do to capture is the core's call. `event.modifierFlags` is
    /// intersected with `.deviceIndependentFlagsMask` to drop the Caps Lock/function bits that
    /// would make an exact compare fragile.
    private func handleCaptureChord(_ event: NSEvent) -> Bool {
        let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        if flags == [.control, .option, .shift] {
            switch event.keyCode {
            case 12: // kVK_ANSI_Q
                summonHud()
                return true
            case 6: // kVK_ANSI_Z
                releaseCapture()
                onReleaseChordTriggered?()
                return true
            default:
                return false
            }
        }
        if flags == [.shift], event.keyCode == 1 { // kVK_ANSI_S
            onPerformanceChordTriggered?()
            return true
        }
        return false
    }

    /// Make the play surface the place captured input actually arrives.
    ///
    /// - `acceptsMouseMovedEvents`: plain (button-up) mouse motion reaches the app only when the
    ///   window asks for it; drags always arrive. Without it, motion worked or not depending on
    ///   where the cursor happened to be when capture began.
    /// - First responder: captured keys have a view that accepts them (see `MetalNSView`).
    /// - The hidden cursor is parked over the middle of the stream. Capture dissociates the cursor
    ///   from the mouse, but clicks are still delivered wherever that frozen cursor sits; left over
    ///   the title bar, the Dock or another app, a click went there instead of to the game (and a
    ///   click on another app suspended capture at once).
    private func prepareSurfaceForCapture() {
        guard let view = surfaceView, let window = view.window else { return }
        window.acceptsMouseMovedEvents = true
        window.makeFirstResponder(view)
        guard window.isKeyWindow else { return }
        let middle = view.convert(NSPoint(x: view.bounds.midX, y: view.bounds.midY), to: nil)
        let onScreen = window.convertPoint(toScreen: middle)
        // Cocoa screen coordinates start at the bottom left of the primary display; Quartz display
        // coordinates start at its top left.
        let primaryHeight = NSScreen.screens.first?.frame.height ?? 0
        CGWarpMouseCursorPosition(CGPoint(x: onScreen.x, y: primaryHeight - onScreen.y))
    }

    /// Stream pixels per point of mouse motion, over the aspect-fit rect the stream is drawn into
    /// (`MetalNSView` uses `.resizeAspect`), so the remote cursor crosses the picture at the same
    /// rate the Mac's cursor would cross the window.
    private func pointToStreamScale() -> Double {
        guard let view = surfaceView as? MetalNSView else { return 1 }
        let stream = view.streamSize
        let bounds = view.bounds.size
        guard stream.width > 0, stream.height > 0, bounds.width > 0, bounds.height > 0 else {
            return Double(view.window?.backingScaleFactor ?? 1)
        }
        return Double(max(stream.width / bounds.width, stream.height / bounds.height))
    }

    // --- Linux input codes (input.md) ----------------------------------------------------
    //
    // The `BTN_*` constants and the button-number mapping live in `MouseButtonMapping` (pure,
    // AppKit-free, unit-tested — see `MouseButtonMappingTests.swift`); the aliases below just
    // save every call site above an extra type name.

    static let btnLeft = MouseButtonMapping.btnLeft
    static let btnRight = MouseButtonMapping.btnRight

    private static func btnCode(forButtonNumber buttonNumber: Int) -> UInt32? {
        MouseButtonMapping.code(for: .other, buttonNumber: buttonNumber)
    }
}
