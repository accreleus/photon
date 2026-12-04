import QuartzCore
import UIKit

/// The video view below GPUI's: one `CAMetalLayer` that core's media engine presents into, as
/// `video_host.rs` does with an `NSView` on macOS (with the GStreamer engine linked, `build.sh`'s
/// `media`; a build without it has no engine and draws nothing here). The app model places it,
/// shows it for a session, hides it otherwise, and gives every new player a fresh layer
/// (`replaceLayer`).
///
/// The Metal layer (and the fake engine's test card) sit in a stage layer that fills the view.
/// When the HUD takes room, the model scales the picture into what is left (`fit`): a transform
/// on the stage only, so the view, the Metal layer's bounds and the engine's drawable keep their
/// size, as macOS's stage does (`video_host.rs`, `Picture::fitted`).
final class VideoView: UIView {
    private(set) var metalLayer = CAMetalLayer()
    private let stage = CALayer()
    /// The view's frame and the box the picture is scaled into, as the model last fitted them
    /// (UIKit points, in the superview's coordinates).
    private var fitted: (region: CGRect, box: CGRect)?

    override init(frame: CGRect) {
        super.init(frame: frame)
        isUserInteractionEnabled = false
        backgroundColor = .black
        // Nothing of the picture is drawn outside the view: the stage, scaled and moved into the
        // fitted box (which `model::room::fitted_box` keeps inside the region), never shows past
        // the view's edge, even for a frame on a stale fit, with a real engine or the fake one.
        clipsToBounds = true
        layer.addSublayer(stage)
        if photon_mobile_fake_engine() {
            // Under the video layer, which the fake engine leaves empty. The card is larger than
            // any screen; cut to the stage it shows the fitted box's edge, so a screenshot shows
            // where the picture meets the HUD.
            stage.masksToBounds = true
            TestCard.add(to: stage)
        }
        install(metalLayer)
    }

    required init?(coder: NSCoder) { fatalError("not used") }

    /// The scale of the screen the view is on (an external display's can differ from the main
    /// screen's); the main screen's before the view is in a window.
    private var screenScale: CGFloat {
        window?.windowScene?.screen.scale ?? UIScreen.main.scale
    }

    private func install(_ layer: CAMetalLayer) {
        layer.frame = CGRect(origin: .zero, size: bounds.size)
        layer.contentsScale = screenScale
        stage.addSublayer(layer)
    }

    /// Move the view to `frame` and its Metal layer with it, now: the model hands the engine the
    /// layer's new size as this returns, so the layer must not wait for the next layout pass
    /// (a grow would otherwise present into the old bounds for a frame).
    func place(_ frame: CGRect) {
        if self.frame != frame {
            self.frame = frame
        }
        // Even at the same frame: the screen's scale may have changed (moved to another display).
        layOutStage()
    }

    /// Scale the picture shown in the view at `region` into `box` (both UIKit points in the
    /// superview; `box` is `region` scaled uniformly, `model::room::fitted_box`). Applied now,
    /// without implicit animation: the model animates the box itself, frame by frame.
    func fit(region: CGRect, fitted box: CGRect) {
        if let fitted, fitted.region == region, fitted.box == box { return }
        fitted = (region, box)
        layOutStage()
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        layOutStage()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        layOutStage()
    }

    /// The stage fills the view, scaled into the fitted box while the HUD takes room; the Metal
    /// layer fills the stage at the screen's scale. Only what changed is set.
    private func layOutStage() {
        let size = bounds.size
        let whole = CGRect(origin: .zero, size: size)
        var transform = CGAffineTransform.identity
        // A fit for another frame (the view has moved since) is stale until the next one.
        if let fitted, fitted.region.size == size, size.width > 0, fitted.box.width > 0 {
            let scale = fitted.box.width / size.width
            transform = CGAffineTransform(
                translationX: fitted.box.midX - fitted.region.midX,
                y: fitted.box.midY - fitted.region.midY
            ).scaledBy(x: scale, y: scale)
        }
        let scale = screenScale
        let center = CGPoint(x: size.width / 2, y: size.height / 2)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        if stage.bounds != whole { stage.bounds = whole }
        if stage.position != center { stage.position = center }
        if stage.affineTransform() != transform { stage.setAffineTransform(transform) }
        if metalLayer.frame != whole { metalLayer.frame = whole }
        if metalLayer.contentsScale != scale { metalLayer.contentsScale = scale }
        CATransaction.commit()
    }

    /// Install a fresh layer and return the old one. The model keeps the old one until the player
    /// that was given it has finished: an engine holds a layer's address unretained.
    func replaceLayer() -> CAMetalLayer {
        let old = metalLayer
        old.removeFromSuperlayer()
        metalLayer = CAMetalLayer()
        install(metalLayer)
        return old
    }
}

/// The fake engine's picture (`build.sh --fake-engine`, debug only): core's fake engine presents
/// nothing, so the video layer carries a test card of coloured squares instead, as macOS's does
/// (`video_host.rs`, `test_card`): a session's screenshots then show the picture's placement and
/// the HUD's glass over it.
private enum TestCard {
    /// Square side and grid, points: larger than any screen.
    static let side: CGFloat = 120
    static let columns = 36
    static let rows = 20

    static func add(to layer: CALayer) {
        let card = CALayer()
        card.frame = CGRect(
            x: 0, y: 0, width: side * CGFloat(columns), height: side * CGFloat(rows))
        for row in 0..<rows {
            for column in 0..<columns {
                let square = CALayer()
                square.frame = CGRect(
                    x: CGFloat(column) * side, y: CGFloat(row) * side, width: side, height: side)
                let light: CGFloat = (row + column) % 2 == 0 ? 1.0 : 0.35
                let (r, g, b) = hue((column / 2 * 37 + row * 23) % 360)
                square.backgroundColor = CGColor(
                    srgbRed: r * light, green: g * light, blue: b * light, alpha: 1)
                card.addSublayer(square)
            }
        }
        layer.addSublayer(card)
    }

    private static func hue(_ degrees: Int) -> (CGFloat, CGFloat, CGFloat) {
        let h = CGFloat(degrees) / 60
        let x = 1 - abs(h.truncatingRemainder(dividingBy: 2) - 1)
        switch Int(h) {
        case 0: return (1, x, 0)
        case 1: return (x, 1, 0)
        case 2: return (0, 1, x)
        case 3: return (0, x, 1)
        case 4: return (x, 0, 1)
        default: return (1, 0, x)
        }
    }
}
