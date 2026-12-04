import AppKit
import QuartzCore

/// Display-synced present pacing (B1).
///
/// Owns a `CADisplayLink` bound to the Metal surface's `NSView` and calls a tick closure once per
/// vsync, with `preferredFrameRateRange` pinned to the stream fps so a variable-refresh (ProMotion)
/// panel **locks** to that rate instead of rate-hunting. Each tick drives one present in the Rust
/// media path (`MediaSession.presentTick()`), replacing the free-running present that let ProMotion
/// hunt (~3 fps present deficit at queue depth 3).
///
/// `CADisplayLink` on macOS is 14+ / iOS 17+ / tvOS 17+ — purpose-built for `CAMetalLayer` pacing
/// and portable to every Apple target (unlike the macOS-only, deprecated `CVDisplayLink`), so this
/// same pacer moves to the shared Apple layer later. `start(on:fps:tick:)` returns `false` on older
/// systems; the caller then leaves the Rust worker free-running (the pre-B1 fallback).
///
/// The class itself targets macOS 13 (the shell's deployment floor), so the `CADisplayLink` type is
/// only named inside `#available(macOS 14.0, *)` blocks; the stored link is held untyped.
@MainActor
final class DisplayLinkPacer: NSObject {
    /// The live `CADisplayLink` (macOS 14+), stored as `AnyObject?` so this class stays 13.0-safe.
    private var link: AnyObject?
    private var onTick: (() -> Void)?

    /// Start a display link on `view`, pinned to `fps`, invoking `tick` on the main thread each
    /// vsync. Returns `false` when a `CADisplayLink` cannot be created (pre-macOS-14), so the caller
    /// falls back to the free-running present.
    func start(on view: NSView, fps: Float, tick: @escaping () -> Void) -> Bool {
        guard #available(macOS 14.0, *) else { return false }
        stop()
        onTick = tick
        // `NSView.displayLink(target:selector:)` targets the display currently showing the view and
        // re-targets automatically if the window moves between displays.
        let link = view.displayLink(target: self, selector: #selector(step(_:)))
        // Pin the entire range to the stream fps so ProMotion locks to it rather than hunting.
        link.preferredFrameRateRange = CAFrameRateRange(minimum: fps, maximum: fps, preferred: fps)
        link.add(to: .main, forMode: .common)
        self.link = link
        return true
    }

    /// Invalidate the display link and drop the tick closure. Idempotent.
    func stop() {
        if #available(macOS 14.0, *), let link = link as? CADisplayLink {
            link.invalidate()
        }
        link = nil
        onTick = nil
    }

    @available(macOS 14.0, *)
    @objc private func step(_ link: CADisplayLink) {
        _ = link
        onTick?()
    }
}
