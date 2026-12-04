import AppKit

@main
enum StreamWindowSizingTests {
    static func main() {
        _ = NSApplication.shared
        let window = NSWindow(contentRect: NSRect(x: 20, y: 20, width: 1280, height: 768),
                              styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        let sizing = StreamWindowSizing()
        let top = window.frame.maxY
        sizing.apply(streamSize: NSSize(width: 2560, height: 1440), to: window)
        let content = window.contentRect(forFrameRect: window.frame)
        precondition(abs(content.width / content.height - 16.0 / 9.0) < 0.001,
                     "Window must fit the stream without a HUD-sized blank strip")
        precondition(abs(window.frame.maxY - top) < 0.001)
        let originalFrame = window.frame
        sizing.apply(streamSize: NSSize(width: 2560, height: 1440), to: window)
        precondition(window.frame == originalFrame, "HUD updates must not resize the window")
        sizing.apply(streamSize: .zero, to: window)
        precondition(window.frame == originalFrame, "Missing metadata must not resize the window")
        sizing.restore()
        precondition(window.contentAspectRatio == .zero, "Library must regain free resizing")
        // Leaving fullscreen after a session constrains the frame against the restored aspect.
        // Assigning the unconstrained window's reported 0x0 ratio back made AppKit compute a NaN
        // height there, throw, and leave the window stuck fullscreen and unresponsive.
        let constrained = window.constrainFrameRect(NSRect(x: 0, y: 0, width: 1512, height: 949), to: nil)
        precondition(constrained.origin.y.isFinite && constrained.height.isFinite,
                     "Restored window must constrain to a finite frame, got \(constrained)")
        print("StreamWindowSizingTests passed: stream aspect, stable updates, restoration")
    }
}
