import Foundation

/// Whether one native keyboard/mouse event should reach the host, given the shell's current
/// capture state (`InputCapture.isCaptured`).
///
/// A pure function of capture state alone: the event kind never changes the answer, because the
/// requirement is unconditional — "forward NO mouse/keyboard events to the session until capture
/// is re-engaged" (`CONNECT-SPEC.md` step 9) applies to every keyboard/mouse event kind
/// identically, not just relative mouse motion. Gamepad forwarding never goes through this
/// decision: `GamepadCapture` follows its own frontmost/session-visible policy, independent of
/// pointer-lock capture (see its own doc comment).
///
/// Kept as a standalone type, not a method on `InputCapture`, so it is testable with no `NSEvent`,
/// no view, and no AppKit main-thread requirement — see `InputForwardingPolicyTests.swift`
/// (`scripts/check/swift-tests.sh macos-input-forwarding`).
///
/// This is the shell-side half of the gate. `core/src/player.rs`'s `InputSink::send` enforces the
/// same rule again, from `capture_active` (set by `MediaSessionController` alongside this one), so
/// a stray shell path that skips this check still cannot forward input the operator can no longer
/// see or intend.
enum InputForwardingPolicy {
    /// `true` when a keyboard/mouse event should be forwarded to the host while capture is
    /// `captured`; `false` when it must be dropped on the shell side without reaching `send`.
    static func shouldForward(captured: Bool) -> Bool {
        captured
    }
}
