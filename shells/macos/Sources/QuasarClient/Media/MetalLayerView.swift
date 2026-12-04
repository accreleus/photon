import SwiftUI
import AppKit
import QuartzCore

/// An `NSView` whose backing layer is a `CAMetalLayer`. This is the surface Rust renders into:
/// the view hands its layer pointer to the `MediaSession` (`attach_metal_layer`), and the Rust
/// media pipeline (libwebrtc → VideoToolbox → Metal) presents decoded frames straight onto it.
///
/// Swift owns only the view/layer; all pixels come from Rust. The view reports its `CAMetalLayer`
/// up via `onLayerReady` so the play screen can attach it to the session.
final class MetalNSView: NSView {
    /// Called once the backing `CAMetalLayer` exists, with that layer.
    var onLayerReady: ((CAMetalLayer) -> Void)?
    /// Fired whenever the surface's shape or identity changes *after* the initial bind: a plain
    /// resize (`layout()` -- this is what actually fires on a fullscreen toggle; AppKit resizes
    /// the view's bounds without necessarily changing backing scale) and a backing-scale change
    /// (`viewDidChangeBackingProperties()` -- a Retina/non-Retina display move). Kept distinct
    /// from `onLayerReady`, which stays the one-time "bind a fresh layer" signal: re-running the
    /// full `attach_metal_layer` policy-locked bind on every resize would let a live stream's
    /// frame cadence stall behind an unrelated control-plane call (NCR-13) -- this goes through
    /// the lock-free `reconfigure_surface` path instead.
    var onSurfaceChanged: ((CAMetalLayer) -> Void)?

    let windowSizing = StreamWindowSizing()
    var streamSize = NSSize.zero

    func updateWindowSizing() {
        if let window { windowSizing.apply(streamSize: streamSize, to: window) }
    }

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        wantsLayer = true
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used") }

    // While input is captured this view is the first responder (InputCapture makes it so), and
    // captured keys are forwarded to the host by InputCapture's event monitor. Accepting them here,
    // with nothing to do, keeps any that still reach the responder chain from ending in AppKit's
    // "invalid input" beep.
    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func keyDown(with event: NSEvent) {}
    override func keyUp(with event: NSEvent) {}

    /// Provide a `CAMetalLayer` as the backing layer.
    override func makeBackingLayer() -> CALayer {
        let layer = CAMetalLayer()
        // Match the screen scale so the drawable is crisp. `viewDidChangeBackingProperties` keeps
        // this in step when the window moves to a display with a different scale factor.
        layer.contentsScale = window?.backingScaleFactor ?? 2.0
        layer.framebufferOnly = false
        layer.isOpaque = true
        // Aspect-fit the decoded frame (Rust sizes drawableSize to the stream resolution) inside
        // the view: undistorted, letterboxed when the window aspect differs. The input layer
        // (InputCapture) normalizes absolute-mouse `ma` over the *same* fit rect, so the streamed
        // cursor tracks the local one instead of the offset seen when normalizing over full bounds.
        layer.contentsGravity = .resizeAspect
        layer.backgroundColor = NSColor.black.cgColor
        return layer
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        syncContentsScale()
        updateWindowSizing()
        if let metal = layer as? CAMetalLayer {
            onLayerReady?(metal)
        }
    }

    /// AppKit calls this when the view's backing store changes — moving between a Retina and a
    /// non-Retina display, or a display-scale change on the same screen. Without it the layer keeps
    /// the scale factor it was born with, so the backing store no longer matches the panel and the
    /// core is still sizing its presentation against a stale surface (SH-07 / MED-12).
    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        syncContentsScale()
        // Reconfigure the presentation surface through the lock-free path (NCR-13) rather than a
        // full re-attach: a scale change needs the engine to know the new backing size, not a new
        // `attach_metal_layer` bind that would take the policy lock.
        if let metal = layer as? CAMetalLayer {
            onSurfaceChanged?(metal)
        }
    }

    /// A plain resize (window resize, fullscreen enter/exit) changes `bounds` without necessarily
    /// changing `backingScaleFactor`, so `viewDidChangeBackingProperties()` alone would miss it --
    /// this is the actual signal a fullscreen toggle fires (NCR-13).
    override func layout() {
        super.layout()
        if let metal = layer as? CAMetalLayer {
            onSurfaceChanged?(metal)
        }
    }

    /// Track the window's backing scale factor on the Metal layer.
    private func syncContentsScale() {
        guard let metal = layer as? CAMetalLayer, let window else { return }
        let scale = window.backingScaleFactor
        guard metal.contentsScale != scale else { return }
        metal.contentsScale = scale
    }
}

/// SwiftUI wrapper hosting `MetalNSView`. `onLayerReady` bubbles the `CAMetalLayer` to the play
/// view so it can attach it to the `MediaSession` and capture input on it.
struct MetalLayerView: NSViewRepresentable {
    /// Receives the backing `CAMetalLayer` once it is created.
    let onLayerReady: (CAMetalLayer) -> Void
    /// Receives the surface on every later shape/identity change (fullscreen toggle, display
    /// change) -- see `MetalNSView.onSurfaceChanged`'s doc comment.
    let onSurfaceChanged: (CAMetalLayer) -> Void
    /// Receives the surface `NSView` so the controller can bind the display-synced pacer (B1) to it.
    let onViewReady: (NSView) -> Void
    /// The input capture sink for keyboard/mouse events on this surface.
    let inputCapture: InputCapture
    let streamSize: NSSize

    func makeNSView(context: Context) -> MetalNSView {
        let view = MetalNSView(frame: .zero)
        view.streamSize = streamSize
        view.onLayerReady = onLayerReady
        view.onSurfaceChanged = onSurfaceChanged
        // The surface itself carries no text or state VoiceOver can read off the layer, so
        // without this it is an unlabelled image in the accessibility tree (NCR-16 iOS-parity
        // follow-up, audit leftover: this was the one remaining unlabelled control on the macOS
        // shell). A screen-reader player still needs to know what it landed on.
        view.setAccessibilityElement(true)
        view.setAccessibilityRole(.image)
        view.setAccessibilityLabel("Streamed session video")
        // Route native NSEvents from this view into the capture sink.
        inputCapture.attach(to: view)
        // Hand the view to the controller so it can start the CADisplayLink pacer once in a window.
        onViewReady(view)
        return view
    }

    static func dismantleNSView(_ nsView: MetalNSView, coordinator: ()) {
        nsView.windowSizing.restore()
    }

    func updateNSView(_ nsView: MetalNSView, context: Context) {
        nsView.streamSize = streamSize
        // Window changes must happen after SwiftUI finishes the current view update.
        DispatchQueue.main.async { [weak nsView] in nsView?.updateWindowSizing() }
    }
}
