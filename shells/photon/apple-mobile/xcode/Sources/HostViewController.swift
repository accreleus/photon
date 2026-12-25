import GameController
import UIKit

#if os(tvOS)
    /// tvOS: a `GCEventViewController`, so controller events can be kept from UIKit while a
    /// session has the pads (`syncControllers`).
    typealias HostViewControllerBase = GCEventViewController
#else
    typealias HostViewControllerBase = UIViewController
#endif

/// The view stack ADR-0004 needs on iOS and tvOS, bottom to top:
///
/// 1. `video`: the `CAMetalLayer` view core's media engine presents into (`VideoView`). The app
///    model places, shows and hides it, and replaces its layer per player, through `PhotonHost`.
/// 2. `gpuiContainer`: the parent gpui-ios's foreign-parent mode adds GPUI's own view to. GPUI
///    draws the shared screens over the app model (`photon::model`); the session screen leaves
///    its video region unpainted so the video shows through.
///
/// Host workarounds for toolkit defects, each to go when its issue is fixed upstream:
///
/// - gpui-toolkit issue 120 (opaque surface): GPUI's layer is cleared of its `opaque` flag after
///   every frame (`makeGPUITransparent`).
/// - gpui-toolkit issue 122 (`show_keyboard` in foreign mode): iOS raises the software keyboard
///   itself while a GPUI text field has focus (`syncKeyboard`). tvOS has no keyboard for GPUI's
///   text view at all; there Select on a text field opens the app's own on-screen keyboard
///   (`photon_mobile_select`), which the remote and a controller drive alike.
/// - gpui-toolkit issue 121 (Select): tvOS turns the remote's Select press into
///   `photon_mobile_select` for the focused control (`installSelectPress`).
/// - gpui-toolkit issue 119 (scene life cycle): the app adopts `UIScene` (`SceneDelegate`).
///
/// The system's part, the host's own: the idle timer (`PhotonSystem`), the accessibility settings
/// (`pushAccessibility`), the audio session (`AppDelegate`), tvOS's controllers through UIKit or
/// not (`syncControllers`) and Menu at the app's root (`HostWindow`).
///
/// Launch arguments, all optional:
///   --seed NAME            debug builds: the model over fixture capabilities, driven to NAME
///                          (`apple-mobile/src/seed.rs`); nothing is stored, nothing is sent
///                          (except `offline`, which signs in to a local fake server and
///                          keeps that sign-in)
///   --forget-dev-keychain  debug builds: delete this app's `.dev` Keychain items first
///   --script "T:key:K;…"   at T seconds after launch dispatch keystroke K (as a remote press;
///                          `select` is the remote's Select, as `photon_mobile_select`)
///   --opaque               leave GPUI's layer opaque, for comparison
///   --zoom Z               tvOS: UIKit points per GPUI point (default 1: the screens lay the TV
///                          form out themselves, `theme::Layout::of(Form::Tv, …)`)
///   --raw-select           tvOS: leave the Select press to gpui-ios (a click at 0,0)
///   --orientation O        iOS: ask the scene for `landscape` or `portrait` (simulators have
///                          no scriptable rotation)
///   --input-trace          debug builds: log game input (`PHOTON_INPUT_TRACE=1`)
///   --log-file             debug builds: write stderr to `tmp/photon.log` in the app container
///   --split                iOS: the split setting on (stream on top, controls below)
///   --controls C           debug builds, iOS: the on-screen pad `auto`, `on` or `off` (the
///                          simulators report a controller, which hides it under Auto)
///   --posture P            debug builds, iOS: a fold the simulator cannot make, `half:T:B` (a
///                          fold band across, T to B points from the top) or `upright:L:R`
///
/// Debug builds read them all; a release build reads none (`LaunchArguments`).
final class HostViewController: HostViewControllerBase {
    private let video = VideoView()
    private let gpuiContainer = UIView()
    private var context: UnsafeMutableRawPointer?
    private var link: CADisplayLink?
    private let arguments = LaunchArguments(CommandLine.arguments)
    /// iOS: how much of the view the software keyboard covers, in UIKit points. Added to the
    /// bottom safe area GPUI gets, so the screens lay out above the keyboard.
    private var keyboardInset: CGFloat = 0

    private var isTV: Bool {
        #if os(tvOS)
            return true
        #else
            return false
        #endif
    }

    private var zoom: CGFloat { isTV ? CGFloat(arguments.zoom) : 1 }

    /// GPUI's view: the one subview gpui-ios added to the container (it also adds a 1x1 text
    /// input view inside it).
    private var gpuiView: UIView? { gpuiContainer.subviews.first }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black
        video.isHidden = true
        video.frame = view.bounds
        view.addSubview(video)
        gpuiContainer.frame = view.bounds
        gpuiContainer.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        gpuiContainer.backgroundColor = .clear
        view.addSubview(gpuiContainer)
        #if DEBUG
            if arguments.forgetDevKeychain {
                photon_mobile_forget_dev_keychain()
            }
        #endif
        #if os(tvOS)
            // Controllers navigate the UI through UIKit, as the remote does, until a game being
            // played takes them (`syncControllers`).
            controllerUserInteractionEnabled = true
            GCController.controllers().forEach { readRemote($0) }
        #endif
        // tvOS: who gets the controllers; iOS: the on-screen pad's Auto setting. Both follow a
        // controller's connecting or disconnecting at once (`controllersChanged`).
        for name in [Notification.Name.GCControllerDidConnect, .GCControllerDidDisconnect] {
            NotificationCenter.default.addObserver(
                self, selector: #selector(controllersChanged(_:)), name: name, object: nil)
        }
        // Low Power Mode caps the display link at 60 Hz: the next tick reports the new rate.
        NotificationCenter.default.addObserver(
            self, selector: #selector(powerStateChanged),
            name: .NSProcessInfoPowerStateDidChange, object: nil)
        HostViewController.pushAccessibility()
        var settings: [Notification.Name] = [
            UIAccessibility.reduceMotionStatusDidChangeNotification,
            UIAccessibility.darkerSystemColorsStatusDidChangeNotification,
            UIAccessibility.reduceTransparencyStatusDidChangeNotification,
        ]
        #if os(iOS)
            settings.append(UIContentSizeCategory.didChangeNotification)
        #endif
        for name in settings {
            NotificationCenter.default.addObserver(
                self, selector: #selector(accessibilityChanged), name: name, object: nil)
        }
        #if os(iOS)
            installHinge()
            NotificationCenter.default.addObserver(
                self, selector: #selector(keyboardFrameChanged(_:)),
                name: UIResponder.keyboardWillChangeFrameNotification, object: nil)
            NotificationCenter.default.addObserver(
                self, selector: #selector(keyboardFrameChanged(_:)),
                name: UIResponder.keyboardWillHideNotification, object: nil)
        #endif
    }

    @objc private func accessibilityChanged() {
        HostViewController.pushAccessibility()
    }

    /// The accessibility settings the screens follow (`photon_mobile_set_accessibility`): Reduce
    /// Motion, Increase Contrast (UIKit's Darker System Colors), Reduce Transparency and, on
    /// iOS, the Dynamic Type size as the body style's point size against its default 17 pt.
    /// tvOS has no text size setting.
    private static func pushAccessibility() {
        #if os(iOS)
            let textScale = Float(UIFont.preferredFont(forTextStyle: .body).pointSize / 17)
        #else
            let textScale: Float = 1
        #endif
        photon_mobile_set_accessibility(
            UIAccessibility.isReduceMotionEnabled, UIAccessibility.isDarkerSystemColorsEnabled,
            UIAccessibility.isReduceTransparencyEnabled, textScale)
    }

    #if os(iOS)
    /// No keyboard avoidance in the toolkit: the keyboard's overlap becomes bottom safe area, so
    /// a form's buttons stay above it.
    ///
    /// The end frame is in the screen's coordinates (the notification's screen, else this view's),
    /// so it is converted from the screen's coordinate space, which also holds in a Stage Manager
    /// or Split View window that does not fill the screen. Only a keyboard docked at the view's
    /// bottom edge, across its whole width, takes room: a floating or undocked (split) iPad
    /// keyboard sits over the content and takes none.
    @objc private func keyboardFrameChanged(_ notification: Notification) {
        var inset: CGFloat = 0
        if notification.name != UIResponder.keyboardWillHideNotification,
            let frame = notification.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect,
            !frame.isEmpty
        {
            let space = (notification.object as? UIScreen ?? screen).coordinateSpace
            let local = view.convert(frame, from: space)
            let overlap = view.bounds.intersection(local)
            let docked =
                !overlap.isNull && local.maxY >= view.bounds.maxY - 1
                && overlap.width >= view.bounds.width - 1
            if docked {
                inset = overlap.height
            }
        }
        guard inset != keyboardInset else { return }
        keyboardInset = inset
        view.setNeedsLayout()
    }
    #endif

    /// iOS 27.1, a foldable (iPhone Duo): whether the hinge is partly open, from the
    /// `UIHingeInteraction`'s last update; `nil` before one, with no hinge in this hierarchy, or
    /// while the hinge reports `.unknown` (which says nothing either way, so the division region
    /// decides alone). It only gates and times the reading; where the fold is comes from the
    /// division reserved region (`pushPosture`).
    private var hingePartlyOpen: Bool?
    private var postureSent: (kind: Int32, start: Float, end: Float)?
    /// The hinge's updates come many times a second while it moves: one layout pass after they
    /// settle (`hingeSettle`) rather than one per update.
    private var hingeSettle: DispatchWorkItem?

    #if os(iOS)
    private func installHinge() {
        if #available(iOS 27.1, *) {
            let interaction = UIHingeInteraction { [weak self] _, update in
                guard let self else { return }
                self.hingePartlyOpen = update.hinge.flatMap { hinge in
                    switch hinge.status {
                    case .partiallyOpen: return true
                    case .closed, .fullyOpen: return false
                    default: return nil
                    }
                }
                self.hingeSettle?.cancel()
                let settle = DispatchWorkItem { [weak self] in
                    guard let self else { return }
                    NSLog("photon-host: hinge \(update.hinge.map { "\($0.status.rawValue)" } ?? "none")")
                    self.view.setNeedsUpdateConstraints()
                    self.view.setNeedsLayout()
                }
                self.hingeSettle = settle
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.15, execute: settle)
            }
            view.addInteraction(interaction)
        }
    }
    #endif

    /// The screen's fold for the session's layout (`photon_mobile_set_posture`): folded while
    /// UIKit reserves an active division region in GPUI's container
    /// (`UIView.reservedRegions(kind: .division)`, iOS 27.1, the HIG's source of truth for the
    /// fold; its frame includes the margins kept clear of interactive content) and the hinge is
    /// not reported fully open or closed. A region wider than tall runs across the screen (the
    /// session splits at it); a taller one runs top to bottom (the pad keeps off it). Flat
    /// otherwise, and always below iOS 27.1. Read on every layout pass, in
    /// `updateViewConstraints` and `viewWillLayoutSubviews`, so a rotation or a change of the
    /// region is followed with the hinge's updates only as a nudge.
    private func pushPosture() {
        var kind: Int32 = 0
        var start: Float = 0
        var end: Float = 0
        #if os(iOS)
            if #available(iOS 27.1, *), hingePartlyOpen != false,
                let division = gpuiContainer.reservedRegions(kind: .division).first(where: {
                    $0.isActive
                })
            {
                let frame = division.frame
                if frame.width >= frame.height {
                    kind = 1
                    start = Float(frame.minY / zoom)
                    end = Float(frame.maxY / zoom)
                } else {
                    kind = 2
                    start = Float(frame.minX / zoom)
                    end = Float(frame.maxX / zoom)
                }
            }
        #endif
        // Debug builds: `--posture` stands in for a fold the simulator cannot make.
        if let forced = arguments.posture {
            (kind, start, end) = forced
        }
        if let sent = postureSent, sent.kind == kind, sent.start == start, sent.end == end {
            return
        }
        postureSent = (kind, start, end)
        NSLog("photon-host: posture kind=\(kind) fold=\(start)..\(end)")
        photon_mobile_set_posture(kind, start, end)
    }

    override func updateViewConstraints() {
        super.updateViewConstraints()
        if context != nil { pushPosture() }
    }

    override func viewWillLayoutSubviews() {
        super.viewWillLayoutSubviews()
        if context != nil { pushPosture() }
    }

    #if os(iOS)
    /// A session on screen keeps the screen's edges for the game (a swipe from the pad near an
    /// edge reaches it first; a second swipe still reaches the system), lets the home indicator
    /// fade and hides the status bar, so the picture has the top of the screen (the upper pane
    /// of a Duo on a table) (`photon_mobile_session_on_screen`, followed in `tick`). All of it
    /// comes back when the session leaves the screen.
    private var sessionOnScreen = false

    override var preferredScreenEdgesDeferringSystemGestures: UIRectEdge {
        sessionOnScreen ? .all : []
    }

    override var prefersHomeIndicatorAutoHidden: Bool { sessionOnScreen }

    override var prefersStatusBarHidden: Bool { sessionOnScreen }
    #endif

    /// The screen this view is on: the window scene's, else the main screen (before the view is
    /// in a window).
    private var screen: UIScreen {
        view.window?.windowScene?.screen ?? UIScreen.main
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        let size = gpuiContainer.bounds.size
        guard size.width > 0, size.height > 0 else { return }
        // GPUI lays out in `size / zoom` points and renders at `scale * zoom`, so every point of
        // the shared screens covers `zoom` UIKit points: the 10-foot scale on tvOS, without
        // touching the screens. The drawable has the container's pixel count either way.
        let zoom = Float(self.zoom)
        let scale = Float(screen.scale) * zoom
        let width = Float(size.width) / zoom
        let height = Float(size.height) / zoom
        let insets = view.safeAreaInsets
        let (top, left, bottom, right) = (
            Float(insets.top) / zoom, Float(insets.left) / zoom,
            Float(max(insets.bottom, keyboardInset)) / zoom, Float(insets.right) / zoom
        )
        if let context {
            photon_mobile_resize(context, width, height, scale)
            photon_mobile_set_safe_area(top, left, bottom, right)
            pushPosture()
            fillContainer()
            return
        }
        let host = PhotonHost(
            context: Unmanaged.passUnretained(self).toOpaque(),
            set_video_visible: { context, visible in
                HostViewController.from(context).video.isHidden = !visible
            },
            place_video: { context, x, y, width, height in
                let host = HostViewController.from(context)
                let zoom = host.zoom
                let frame = CGRect(
                    x: CGFloat(x) * zoom, y: CGFloat(y) * zoom, width: CGFloat(width) * zoom,
                    height: CGFloat(height) * zoom)
                host.video.place(frame)
            },
            replace_video_layer: { context in
                let old = HostViewController.from(context).video.replaceLayer()
                return Unmanaged.passRetained(old).toOpaque()
            },
            video_layer: { context in
                Unmanaged.passUnretained(HostViewController.from(context).video.metalLayer)
                    .toOpaque()
            },
            fit_video: { context, x, y, width, height, fx, fy, fwidth, fheight in
                let host = HostViewController.from(context)
                let zoom = host.zoom
                let rect = { (x: Float, y: Float, w: Float, h: Float) in
                    CGRect(
                        x: CGFloat(x) * zoom, y: CGFloat(y) * zoom, width: CGFloat(w) * zoom,
                        height: CGFloat(h) * zoom)
                }
                host.video.fit(
                    region: rect(x, y, width, height), fitted: rect(fx, fy, fwidth, fheight))
            })
        // The app's own switch, not this controller's: no context, valid for the process. It is
        // held exactly while a stream plays (`photon::awake`), so the audio session follows it
        // too (`AudioSession.streamPlaying`, which keeps that wish and re-applies it after an
        // interruption or a media services reset).
        let system = PhotonSystem(
            context: nil,
            set_idle_timer_disabled: { _, disabled in
                UIApplication.shared.isIdleTimerDisabled = disabled
                NSLog("photon-host: idle timer \(disabled ? "disabled" : "enabled")")
                AudioSession.shared.streamPlaying(disabled)
            })
        let native = screen.nativeBounds.size
        let device = UIDevice.current
        context = device.systemName.withCString { osName in
            device.systemVersion.withCString { osVersion in
                arguments.seed.withOptionalCString { seed in
                    photon_mobile_create(
                        Unmanaged.passUnretained(gpuiContainer).toOpaque(), width, height, scale,
                        isTV, top, left, bottom, right, host, system,
                        PhotonDevice(
                            os_name: osName, os_version: osVersion,
                            width_px: UInt32(native.width), height_px: UInt32(native.height),
                            scale: Double(screen.nativeScale),
                            refresh_hz: Double(refreshRate),
                            idiom: HostViewController.idiom(device)),
                        seed)
                }
            }
        }
        fillContainer()
        guard context != nil else {
            // No view (`photon_mobile_create` logged why): nothing to pump frames into.
            NSLog("photon-host: GPUI context not created; no display link")
            return
        }
        pushPosture()
        #if DEBUG
            // Debug-only exports (`cfg(debug_assertions)` in `apple-mobile/src/lib.rs`).
            if arguments.split { photon_mobile_set_touch_split(true) }
            if let controls = arguments.controls {
                controls.withCString { photon_mobile_set_touch_controls($0) }
            }
        #endif
        NSLog(
            "photon-host: created GPUI context=\(String(describing: context)) size=\(size) scale=\(scale) insets=\(insets) seed=\(arguments.seed ?? "none")"
        )
        // The link retains its target: a weak proxy, so the link never keeps this controller.
        let link = CADisplayLink(
            target: WeakDisplayLinkTarget(self), selector: #selector(WeakDisplayLinkTarget.tick(_:)))
        // No frame is drawn while the scene is in the background (see `enteredBackground`); a
        // launch that is backgrounded before its first layout starts with the link paused.
        link.isPaused = view.window?.windowScene?.activationState == .background
        #if os(iOS)
            // ProMotion: a link with no range runs at 60 Hz, so scrolling and the momentum fling
            // were drawn at half the panel's rate. Ask for the screen's full rate. It takes
            // effect only with `CADisableMinimumFrameDurationOnPhone` in Info-ios.plist, which
            // lifts the 60 Hz cap iOS puts on iPhone apps. GPUI still draws only when something
            // changed; an idle tick is cheap.
            let fastest = Float(screen.maximumFramesPerSecond)
            link.preferredFrameRateRange = CAFrameRateRange(
                minimum: min(60, fastest), maximum: fastest, preferred: fastest)
        #endif
        link.add(to: .main, forMode: .common)
        self.link = link
        runScript()
        applyOrientation()
        installSelectPress()
        // tvOS: the focus engine delivers remote presses to the focused view; make it GPUI's.
        setNeedsFocusUpdate()
        updateFocusIfNeeded()
    }

    /// The scene entered the background: the app model ends a session on screen and waits,
    /// bounded and off the main thread, for its release and for a sign-out or removal still
    /// queued (`photon_mobile_entered_background`). The app is given the time with a background
    /// task, which the model's `done` ends; this returns at once.
    ///
    /// Frames stop first: nothing is drawn while the app is in the background. On an Apple TV
    /// simulator that had never been used, the app was backgrounded as it launched and the next
    /// frame failed to resolve any font in GPUI's text system (which then panics, and the window
    /// froze); iOS also refuses GPU work from a background app. The first frame after launch or
    /// after coming back is drawn in the foreground (`willEnterForeground`).
    func enteredBackground() {
        guard context != nil else { return }
        link?.isPaused = true
        NSLog("photon-host: entered the background; frames paused")
        let task = BackgroundTask(name: "photon.leave-foreground")
        photon_mobile_entered_background(
            PhotonDone(
                context: Unmanaged.passRetained(task).toOpaque(),
                done: { context in
                    let task = Unmanaged<BackgroundTask>.fromOpaque(context!).takeRetainedValue()
                    DispatchQueue.main.async { task.end() }
                }))
    }

    /// The scene is coming back to the foreground: frames resume.
    func willEnterForeground() {
        guard context != nil else { return }
        photon_mobile_entering_foreground()
        guard let link, link.isPaused else { return }
        link.isPaused = false
        NSLog("photon-host: entering the foreground; frames resumed")
    }

    /// The app is terminating or the scene is going away: end the session and drain the storage
    /// queue (`photon_mobile_terminate`), then tear GPUI's view down. Once.
    func terminate() {
        guard let context else { return }
        NSLog("photon-host: terminating")
        link?.invalidate()
        link = nil
        hingeSettle?.cancel()
        hingeSettle = nil
        photon_mobile_terminate()
        photon_mobile_destroy(context)
        self.context = nil
    }

    /// `PhotonDevice.idiom`: 0 phone, 1 pad, 2 TV. What the screens call the device is the app
    /// model's (`photon::device::Form`); this only reports what UIKit says.
    private static func idiom(_ device: UIDevice) -> UInt32 {
        switch device.userInterfaceIdiom {
        case .pad: return 1
        case .tv: return 2
        default: return 0
        }
    }

    private static func from(_ context: UnsafeMutableRawPointer?) -> HostViewController {
        Unmanaged<HostViewController>.fromOpaque(context!).takeUnretainedValue()
    }

    /// gpui-ios sizes its view to the logical size it is given; with a zoom that is smaller than
    /// the container, so stretch it back: the drawable already has the container's pixel count.
    private func fillContainer() {
        gpuiView?.frame = gpuiContainer.bounds
    }

    override var preferredFocusEnvironments: [UIFocusEnvironment] {
        return gpuiView.map { [$0] } ?? super.preferredFocusEnvironments
    }

    /// tvOS, gpui-toolkit issue 121: gpui-ios turns the remote's Select press into a mouse click
    /// at the last pointer position (`touch.rs`, `handle_press`), which a remote never moves:
    /// Select clicks whatever is at the top-left corner and activates nothing. Recognise Select
    /// here instead and hand it to the app (`photon_mobile_select`): `enter`, which the kit's
    /// focused Button (or a form's Submit binding) acts on, or on a text field the app's
    /// on-screen keyboard (issue 122). A controller's A arrives here too, as Select, while UIKit
    /// has the controllers (`syncControllers`).
    private func installSelectPress() {
        #if os(tvOS)
            guard !arguments.rawSelect, let gpuiView else { return }
            let select = UITapGestureRecognizer(target: self, action: #selector(selectPressed))
            select.allowedPressTypes = [NSNumber(value: UIPress.PressType.select.rawValue)]
            select.delaysTouchesBegan = true
            gpuiView.addGestureRecognizer(select)
        #endif
    }

    @objc private func selectPressed() {
        NSLog("photon-host: Select")
        photon_mobile_select()
    }

    fileprivate func tick(_ link: CADisplayLink) {
        if let context { photon_mobile_request_frame(context) }
        makeGPUITransparent()
        syncRefreshRate()
        syncKeyboard()
        syncControllers()
        syncSession()
    }

    /// The refresh rate last reported (`photon_mobile_set_refresh_rate`).
    private var refreshSent = 0

    /// Low Power Mode is on (`NSProcessInfoPowerStateDidChange`, `powerStateChanged`).
    private var lowPower = ProcessInfo.processInfo.isLowPowerModeEnabled

    @objc private func powerStateChanged() {
        // Posted on whichever thread changed the state; the tick reads it on the main thread.
        DispatchQueue.main.async { [weak self] in
            self?.lowPower = ProcessInfo.processInfo.isLowPowerModeEnabled
        }
    }

    /// The rate the screen draws at now: its fastest, except in Low Power Mode, which caps a
    /// ProMotion panel's display link at 60 Hz while `maximumFramesPerSecond` still says 120.
    private var refreshRate: Int {
        let fastest = screen.maximumFramesPerSecond
        return lowPower ? min(fastest, 60) : fastest
    }

    /// Report the screen's refresh rate when it changes (it drops on a ProMotion panel in Low
    /// Power Mode). Core reports it with its telemetry (`display_refresh_hz`).
    private func syncRefreshRate() {
        let hz = refreshRate
        guard hz > 0, hz != refreshSent else { return }
        refreshSent = hz
        NSLog("photon-host: refresh rate \(hz) Hz")
        photon_mobile_set_refresh_rate(Double(hz))
    }

    /// iOS: follow `photon_mobile_session_on_screen` (edge gestures, the home indicator, the
    /// status bar). The status bar's going changes the safe area, which the next layout pushes
    /// (`viewDidLayoutSubviews`), so the session's area grows into its room.
    private func syncSession() {
        #if os(iOS)
            let session = photon_mobile_session_on_screen()
            guard session != sessionOnScreen else { return }
            sessionOnScreen = session
            setNeedsUpdateOfScreenEdgesDeferringSystemGestures()
            setNeedsUpdateOfHomeIndicatorAutoHidden()
            setNeedsStatusBarAppearanceUpdate()
        #endif
    }

    /// A controller connected or disconnected: the view counts them again and redraws. tvOS:
    /// whether they pass through UIKit follows at once (a pad that sleeps mid-game gives the
    /// remote back), and a Siri Remote that connects gets its Menu and Play/Pause read. iOS: the
    /// on-screen pad hides or shows under its Auto setting.
    @objc private func controllersChanged(_ notification: Notification) {
        #if os(tvOS)
            if notification.name == .GCControllerDidConnect,
                let controller = notification.object as? GCController
            {
                readRemote(controller)
            }
        #endif
        photon_mobile_controllers_changed()
    }

    #if os(tvOS)
    /// The Siri Remote (a micro gamepad with no extended profile) while UIKit does not have the
    /// controllers (a game is being played, `syncControllers`): its Menu (`buttonMenu`, Back on
    /// the second-generation remote) and Play/Pause (`buttonX`) reach the app as the presses
    /// UIKit would have made, `escape` and `space`, which summon the session menu
    /// (`keys::session_menu_keys`). While UIKit has the controllers it delivers those presses
    /// itself, so these handlers do nothing then. Handlers, not polling, as GameController asks
    /// for the menu button.
    private func readRemote(_ controller: GCController) {
        guard controller.extendedGamepad == nil, let remote = controller.microGamepad else {
            return
        }
        weak let host = self
        let press = { (key: String) -> GCControllerButtonValueChangedHandler in
            return { _, _, pressed in
                guard pressed, let host, !host.controllerUserInteractionEnabled else { return }
                NSLog("photon-host: remote \(key) through GameController")
                key.withCString { photon_mobile_send_key($0) }
            }
        }
        remote.buttonMenu.pressedChangedHandler = press("escape")
        remote.buttonX.pressedChangedHandler = press("space")
    }
    #endif

    /// tvOS: controller events go through UIKit (which navigates with A, B, Menu, the d-pad and
    /// the left stick, as with the remote) except while a game is being played with a controller
    /// connected (`photon_mobile_controllers_to_system`): then the game alone gets them, through
    /// the GameController framework. The remote is a game controller to `GCEventViewController`
    /// as well; while this is off its Menu and Play/Pause are read through GameController
    /// (`readRemote`) and summon the session menu, which gives UIKit the controllers back.
    private func syncControllers() {
        #if os(tvOS)
            let toSystem = photon_mobile_controllers_to_system()
            if controllerUserInteractionEnabled != toSystem {
                controllerUserInteractionEnabled = toSystem
                NSLog("photon-host: controllers to UIKit \(toSystem)")
            }
        #endif
    }

    /// iOS, gpui-toolkit issue 122: the software keyboard follows GPUI's focus. gpui-ios routes
    /// typed text from its hidden `UIKeyInput` view (the GPUI view's first subview) to the focused
    /// input, but in foreign-parent mode nothing makes that view first responder when a field
    /// gains focus. (Return on that keyboard inserts a newline instead of submitting, issue 123;
    /// the Continue and Sign in buttons submit.) Any GPUI text field raises it; the keyboard's
    /// traits follow the field (`photon_mobile_focused_field`: URL, e-mail, secure, default).
    private func syncKeyboard() {
        #if os(iOS)
            guard let input = gpuiView?.subviews.first else { return }
            let field = photon_mobile_focused_field()
            let wants = field != 0
            if wants, field != keyboardField, let text = input as? UITextView {
                applyKeyboardTraits(field, to: text)
                if text.isFirstResponder { text.reloadInputViews() }
            }
            if wants { keyboardField = field }
            if wants && !input.isFirstResponder {
                input.becomeFirstResponder()
            } else if !wants && input.isFirstResponder {
                input.resignFirstResponder()
            }
        #endif
    }

    #if os(iOS)
        /// The traits last set on GPUI's text view (`photon_mobile_focused_field`'s number).
        private var keyboardField: Int32 = 0

        /// Set the software keyboard's traits for `field` (1 URL, 2 e-mail, 3 secure, else the
        /// default) on gpui-ios's text view (a `UITextView`).
        ///
        /// No `textContentType`, so no AutoFill: gpui-ios's `GPUITextInputView` mirrors only
        /// `insertText:`, `deleteBackward` and marked text into GPUI, while AutoFill (a saved
        /// login, a suggested strong password) replaces the view's text wholesale, and one hidden
        /// view serves every field, so a filled e-mail and password pair could not reach their
        /// two fields. The keyboard and secure entry still follow the field.
        private func applyKeyboardTraits(_ field: Int32, to text: UITextView) {
            text.isSecureTextEntry = field == 3
            text.textContentType = nil
            switch field {
            case 1:
                text.keyboardType = .URL
            case 2:
                text.keyboardType = .emailAddress
            default:
                text.keyboardType = .default
            }
            let literal = field != 4
            text.autocapitalizationType = literal ? .none : .sentences
            text.autocorrectionType = literal ? .no : .default
            text.spellCheckingType = literal ? .no : .default
        }
    #endif

    /// gpui-toolkit issue 120: gpui-ios builds its wgpu surface with `transparent: false`
    /// (`window/renderer.rs`), so wgpu-hal sets the layer `opaque = YES` on every (re)configure;
    /// GPUI itself clears to transparent and blends to premultiplied alpha, so clearing the flag is
    /// all that is missing for the video below to show through.
    private func makeGPUITransparent() {
        guard !arguments.opaque, let layer = gpuiView?.layer as? CAMetalLayer else { return }
        if layer.isOpaque { layer.isOpaque = false }
    }

    /// `--orientation landscape|portrait` (iOS): ask the scene for that orientation, so a
    /// simulator run (which has no scriptable rotation) can be laid out and checked either way.
    private func applyOrientation() {
        #if os(iOS)
            guard let wanted = arguments.orientation,
                let scene = view.window?.windowScene
            else { return }
            let orientations: UIInterfaceOrientationMask =
                wanted == "landscape" ? .landscapeRight : .portrait
            scene.requestGeometryUpdate(.iOS(interfaceOrientations: orientations)) { error in
                NSLog("photon-host: orientation \(wanted) refused: \(error)")
            }
        #endif
    }

    private func runScript() {
        for step in arguments.script {
            DispatchQueue.main.asyncAfter(deadline: .now() + step.at) {
                NSLog("photon-host: script key \(step.key)")
                if step.key == "select" {
                    photon_mobile_select()
                } else {
                    step.key.withCString { photon_mobile_send_key($0) }
                }
            }
        }
    }
}

/// The display link's target: `CADisplayLink` retains its target, so the controller is held
/// weakly here and the link is invalidated once the controller is gone.
private final class WeakDisplayLinkTarget: NSObject {
    private weak var host: HostViewController?

    init(_ host: HostViewController) {
        self.host = host
    }

    @objc func tick(_ link: CADisplayLink) {
        guard let host else {
            link.invalidate()
            return
        }
        host.tick(link)
    }
}

/// A `UIApplication` background task: the time the app keeps after it leaves the foreground, ended
/// by `end()` or by the system when it runs out. Main thread.
final class BackgroundTask {
    private var identifier: UIBackgroundTaskIdentifier = .invalid

    init(name: String) {
        identifier = UIApplication.shared.beginBackgroundTask(withName: name) { [weak self] in
            NSLog("photon-host: the background task ran out")
            self?.end()
        }
    }

    func end() {
        guard identifier != .invalid else { return }
        UIApplication.shared.endBackgroundTask(identifier)
        identifier = .invalid
        NSLog("photon-host: background task ended")
    }
}

struct LaunchArguments {
    struct Step {
        let at: TimeInterval
        let key: String
    }

    var seed: String?
    var forgetDevKeychain = false
    var script: [Step] = []
    var opaque = false
    var rawSelect = false
    /// iOS: `landscape` or `portrait`, asked of the scene once the view is laid out.
    var orientation: String?
    /// iOS: start with the split setting on (stream on top, controls below).
    var split = false
    /// Debug builds, iOS: the on-screen pad's setting for this run.
    var controls: String?
    /// Debug builds, iOS: a forced fold (`photon_mobile_set_posture`'s kind, start, end).
    var posture: (Int32, Float, Float)?
    /// tvOS only: how many UIKit points one GPUI point covers. 1 by default: the screens scale
    /// themselves to the TV form (1.93 at 1920 × 1080), so a zoom would scale them twice.
    var zoom = 1.0

    init(_ arguments: [String]) {
        // Every option is a simulator or test aid: a release build reads none of them.
        #if DEBUG
        var iterator = arguments.dropFirst().makeIterator()
        while let argument = iterator.next() {
            switch argument {
            case "--seed": seed = iterator.next()
            case "--forget-dev-keychain": forgetDevKeychain = true
            case "--opaque": opaque = true
            case "--raw-select": rawSelect = true
            case "--orientation": orientation = iterator.next()
            case "--split": split = true
            case "--zoom": zoom = Double(iterator.next() ?? "") ?? zoom
            // Trace game input (`PHOTON_INPUT_TRACE`), for a simulator run whose launcher sets no
            // environment.
            case "--input-trace": setenv("PHOTON_INPUT_TRACE", "1", 1)
            case "--controls": controls = iterator.next()
            case "--posture":
                let parts = (iterator.next() ?? "").split(separator: ":").map(String.init)
                if parts.count == 3, let start = Float(parts[1]), let end = Float(parts[2]) {
                    switch parts[0] {
                    case "half": posture = (1, start, end)
                    case "upright": posture = (2, start, end)
                    default: break
                    }
                }
            // Stderr (the app's log lines) to `tmp/photon.log` in the app's container, for a
            // simulator run whose launcher keeps no console.
            case "--log-file":
                freopen(NSTemporaryDirectory() + "photon.log", "a", stderr)
                setvbuf(stderr, nil, _IOLBF, 0)
            case "--script":
                script = (iterator.next() ?? "").split(separator: ";").compactMap { step in
                    let parts = step.split(separator: ":", maxSplits: 2).map(String.init)
                    guard parts.count == 3, parts[1] == "key", let at = TimeInterval(parts[0])
                    else { return nil }
                    return Step(at: at, key: parts[2])
                }
            default: break
            }
        }
        #else
        _ = arguments
        #endif
    }
}

extension Optional where Wrapped == String {
    func withOptionalCString<R>(_ body: (UnsafePointer<CChar>?) -> R) -> R {
        switch self {
        case .some(let text): return text.withCString { body($0) }
        case .none: return body(nil)
        }
    }
}
