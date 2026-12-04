import AppKit

/// Keeps a windowed stream at its native aspect ratio. The HUD is an overlay and contributes
/// no extra height or width. Fullscreen retains aspect-fit presentation on the physical display.
final class StreamWindowSizing {
    private weak var window: NSWindow?
    private var previousAspect = NSSize.zero
    private var appliedSize = NSSize.zero

    func apply(streamSize: NSSize, to window: NSWindow) {
        guard streamSize.width > 0, streamSize.height > 0,
              !window.styleMask.contains(.fullScreen) else { return }
        if self.window !== window {
            restore()
            self.window = window
            previousAspect = window.contentAspectRatio
        }
        guard appliedSize != streamSize else { return }
        appliedSize = streamSize
        let content = window.contentRect(forFrameRect: window.frame)
        let ratio = streamSize.width / streamSize.height
        let minimum = window.contentRect(forFrameRect: NSRect(origin: .zero, size: window.minSize)).size
        var width = max(content.width, minimum.width, minimum.height * ratio)
        if let screen = window.screen {
            let available = window.contentRect(forFrameRect: screen.visibleFrame).size
            width = min(width, available.width, available.height * ratio)
        }
        let target = NSRect(origin: content.origin, size: NSSize(width: width, height: width / ratio))
        var frame = window.frameRect(forContentRect: target)
        frame.origin.y = window.frame.maxY - frame.height
        window.contentAspectRatio = streamSize
        window.setFrame(frame, display: true)
    }

    func restore() {
        if let window {
            if previousAspect.width > 0, previousAspect.height > 0 {
                window.contentAspectRatio = previousAspect
            } else {
                // An unconstrained window reports a 0x0 aspect ratio, but assigning 0x0 back does
                // not clear the constraint: AppKit then divides by it, constrains the frame to a
                // NaN height when fullscreen exits, throws, and leaves the window stuck and
                // unresponsive. The aspect ratio and the resize increments are mutually
                // exclusive, so setting the default increments is what clears the ratio.
                window.contentResizeIncrements = NSSize(width: 1, height: 1)
            }
        }
        window = nil
        appliedSize = .zero
    }
}
