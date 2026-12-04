import AppKit
import SwiftUI

/// Native toolbar material composites over the window's backing color in fullscreen.
/// Keep that backing in the same cool dark family as Quasar rather than the system gray.
struct NativeToolbarStyle: NSViewRepresentable {
    var reduceTransparency: Bool
    func makeNSView(context: Context) -> ToolbarWindowAnchor { ToolbarWindowAnchor() }
    func updateNSView(_ view: ToolbarWindowAnchor, context: Context) { view.apply() }

    final class ToolbarWindowAnchor: NSView {
        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            NotificationCenter.default.removeObserver(self)
            if let window {
                for name in [NSWindow.didEnterFullScreenNotification, NSWindow.didExitFullScreenNotification] {
                    NotificationCenter.default.addObserver(self, selector: #selector(refreshStyle(_:)), name: name, object: window)
                }
            }
            apply()
        }
        deinit { NotificationCenter.default.removeObserver(self) }
        @objc private func refreshStyle(_ notification: Notification) { apply() }
        func apply() {
            guard let window else { return }
            window.appearance = NSAppearance(named: .darkAqua)
            window.backgroundColor = NSColor(srgbRed: 0.045, green: 0.05, blue: 0.075, alpha: 1)
            window.titlebarAppearsTransparent = true
            window.titlebarSeparatorStyle = .line
        }
    }
}
