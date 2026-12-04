import Foundation

/// De-duplicates `NSEvent.flagsChanged` press/release sends against already-reported state
/// (SH-02).
///
/// The *direction* (press vs release) is decided by the caller from the authoritative, live
/// modifier bit in `NSEvent.modifierFlags` — NOT from remembered toggle state. The original
/// toggle-based design (flip held-membership on every flagsChanged) assumed macOS always
/// delivers a matched press/release pair, but `InputCapture`'s monitor is a **local** monitor: a
/// modifier held down while Photon is not the key window, then released after focus returns,
/// arrives as a single, unmatched flagsChanged. A pure toggle reads that lone event as *another*
/// press (since the matching "press" toggle for this stretch was never seen), leaving the host
/// thinking the key is stuck down. Deriving `pressed` from the live bit sidesteps that: whatever
/// happened while unfocused, this flagsChanged reports the key's actual current state, so an
/// unmatched release-transition still correctly produces a release, never a press.
///
/// `InputCapture` reads the DEVICE-DEPENDENT `NX_DEVICE*KEYMASK` bit for the key's specific side
/// (`event.modifierFlags.rawValue`, not the device-independent `.shift`/`.control`/`.option`/
/// `.command` flags — see `InputCapture.deviceModifierMask`'s doc comment for why: the
/// device-independent flags are the OR of both keys in a pair and can't tell "this key released"
/// from "the other key in the pair is still down") and passes the resulting `Bool` in. Because
/// that bit is specific to the exact physical key, `update` never needs to reconcile two keys
/// sharing one bit — the only remaining duplicate case is a stray repeated flagsChanged for the
/// same key reporting state already reported (defensive; not expected to be observed in
/// practice). Caps Lock does not go through this type at all (see `InputCapture`'s doc comment on
/// why it needs its own transition-tracked make+break handling instead of a held/live-bit model).
///
/// Foundation-only (no `AppKit`) so it is unit-testable without linking the Rust static library —
/// see `scripts/check/test-macos-transport-security.sh`.
struct ModifierKeyTracker {
    private(set) var held: Set<UInt32> = []

    /// - Parameters:
    ///   - code: the evdev code for the physical key that generated this `flagsChanged`.
    ///   - pressed: the caller's live read of whether that specific physical key's
    ///     device-dependent bit is currently set in `event.modifierFlags.rawValue`.
    /// - Returns: `true`/`false` for the direction to send, or `nil` only to suppress an
    ///   exact-duplicate **press** (a stray repeated flagsChanged reporting state already sent) —
    ///   a release transition is always reported (`false`), even for a key this tracker never saw
    ///   pressed, because `flagsChanged` only fires on a genuine transition of that specific
    ///   physical key: an "unmatched" release is still a real release, and telling the host to
    ///   release a key it may not think is held is a harmless, idempotent no-op — never send a
    ///   phantom press instead, which is what the toggle-based design this replaces used to do.
    mutating func update(code: UInt32, pressed: Bool) -> Bool? {
        if pressed {
            guard held.insert(code).inserted else { return nil }
            return true
        }
        held.remove(code)
        return false
    }

    /// Drop all held state without emitting breaks — callers that need break events for teardown
    /// use `held` before calling this (mirrors `InputCapture.releaseHeldInputs`).
    mutating func reset() {
        held.removeAll()
    }
}
