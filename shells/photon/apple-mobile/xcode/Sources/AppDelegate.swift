import AVFoundation
import UIKit

// The SDK 27 apps must use the UIScene life cycle (an app without it traps at launch), so the
// window lives in SceneDelegate and this delegate is the app's entry point and its audio session.
// gpui-toolkit issue 119: gpui-ios's own `run_app` path has no scene life cycle; this host uses
// foreign-parent mode, where the scene is the host's, and the toolkit patch the spike recorded
// (apple-mobile/toolkit-patches/0001-scene-lifecycle-issue-119.patch) is only needed for `run_app`.
//
// `import AVFoundation` here and `import GameController` in HostViewController also link those
// frameworks for the Rust staticlib (the GameController reader, `platform::apple_gamepad`).
@main
final class AppDelegate: UIResponder, UIApplicationDelegate {
    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
    ) -> Bool {
        AudioSession.shared.start()
        return true
    }

    /// Only delivered to an app that is running (not suspended) when it is terminated; the scene
    /// usually disconnects first, and `terminate` runs once either way.
    func applicationWillTerminate(_ application: UIApplication) {
        for scene in application.connectedScenes {
            (scene.delegate as? SceneDelegate)?.host?.terminate()
        }
    }
}

/// The app's `AVAudioSession`. A stream's sound is the app's main content: `.playback`, so it
/// plays with iOS's silent switch on and keeps playing as the app's audio, with `.moviePlayback`
/// for the system's tuning for long-form video. The category is set at launch; the session is
/// active only while a stream plays (`streamPlaying`), so browsing the library does not stop the
/// music another app is playing. The route (speakers, AirPlay, headphones) stays the system's. No
/// microphone: `.playback` records nothing.
///
/// What the session should be (`wantsActive`) is kept here, apart from what the system last did
/// to it: an interruption (a call, Siri, an alarm) deactivates it behind the app's back, and
/// its end re-activates it while a stream should still be playing; a media services reset
/// discards the category and activation, which are applied again, and the live stream rebuilds
/// its audio output on the new session (`photon_mobile_audio_services_reset`); an activation that
/// failed (another app holding a non-mixable session) is retried, a few times on a timer and again
/// when the scene becomes active. Nothing is retried during an interruption: its end re-activates
/// the session. Main thread only.
final class AudioSession: NSObject {
    static let shared = AudioSession()

    /// A stream is playing, so the session should be active.
    private var wantsActive = false
    /// The last activation (or deactivation) the system accepted matches `wantsActive`.
    private var applied = true
    /// Between an interruption's `.began` and its `.ended`: the system holds the audio, so an
    /// activation would only fail (or take it back from a call).
    private var inInterruption = false
    private var retry: DispatchWorkItem?
    private var retries = 0
    private static let maxRetries = 5

    private var session: AVAudioSession { AVAudioSession.sharedInstance() }

    func start() {
        setCategory()
        let center = NotificationCenter.default
        center.addObserver(
            self, selector: #selector(interrupted(_:)),
            name: AVAudioSession.interruptionNotification, object: session)
        center.addObserver(
            self, selector: #selector(mediaServicesReset(_:)),
            name: AVAudioSession.mediaServicesWereResetNotification, object: session)
    }

    private func setCategory() {
        do {
            try session.setCategory(.playback, mode: .moviePlayback)
            NSLog("photon-host: audio session category .playback")
        } catch {
            NSLog("photon-host: audio session not set up: \(error)")
        }
    }

    /// A stream started or stopped playing: the audio session is active only meanwhile, and
    /// other apps' audio resumes when it ends (`notifyOthersOnDeactivation`).
    func streamPlaying(_ playing: Bool) {
        guard playing != wantsActive || !applied else { return }
        wantsActive = playing
        retries = 0
        apply()
    }

    /// The scene became active: try again an activation that has not taken, unless an
    /// interruption still holds the audio.
    func retryIfNeeded() {
        guard !applied, !inInterruption else { return }
        retries = 0
        apply()
    }

    private func apply() {
        retry?.cancel()
        retry = nil
        let playing = wantsActive
        do {
            try session.setActive(playing, options: playing ? [] : .notifyOthersOnDeactivation)
            applied = true
            NSLog("photon-host: audio session \(playing ? "active" : "inactive")")
        } catch {
            applied = false
            NSLog("photon-host: audio session not \(playing ? "activated" : "deactivated"): \(error)")
            scheduleRetry()
        }
    }

    private func scheduleRetry() {
        guard retries < AudioSession.maxRetries, !inInterruption else { return }
        retries += 1
        let item = DispatchWorkItem { [weak self] in self?.apply() }
        retry = item
        DispatchQueue.main.asyncAfter(deadline: .now() + Double(retries), execute: item)
    }

    /// An interruption deactivated the session; when it ends, a stream that should still be
    /// playing gets its session back. The notifications may arrive off the main thread: hop to
    /// it.
    @objc private func interrupted(_ notification: Notification) {
        guard let raw = notification.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt,
            let type = AVAudioSession.InterruptionType(rawValue: raw)
        else { return }
        DispatchQueue.main.async { [self] in
            switch type {
            case .began:
                NSLog("photon-host: audio session interrupted")
                inInterruption = true
                retry?.cancel()
                retry = nil
                if wantsActive { applied = false }
            case .ended:
                NSLog("photon-host: audio session interruption ended")
                inInterruption = false
                guard wantsActive else { return }
                retries = 0
                apply()
            @unknown default:
                break
            }
        }
    }

    /// The media services were reset: every session object's settings are gone. Set the category
    /// again, and the activation if a stream is playing.
    @objc private func mediaServicesReset(_ notification: Notification) {
        DispatchQueue.main.async { [self] in
            NSLog("photon-host: media services were reset; audio session set up again")
            setCategory()
            retries = 0
            // A reset ends whatever interruption was in progress with it.
            inInterruption = false
            if wantsActive {
                apply()
            } else {
                applied = true
            }
            // The stream's audio sink was made on the dead session: rebuilt on this one.
            photon_mobile_audio_services_reset()
        }
    }
}

/// Reports the scene's life cycle to the app model, which decides what it means
/// (`AppModel::entered_background`, `QuitHandle::quit`), and stops frames while the scene is in
/// the background.
///
/// tvOS idle: the screensaver is a background transition, so it ends a session (core's
/// `leaving_foreground`). The app model disables the idle timer while a stream plays and enables
/// it again when play stops (`PhotonSystem.set_idle_timer_disabled`, the platform layer's
/// `WakeAssertion`), so a stream is not ended by the screensaver.
final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    var host: HostViewController? { window?.rootViewController as? HostViewController }

    func sceneDidEnterBackground(_ scene: UIScene) {
        host?.enteredBackground()
    }

    func sceneWillEnterForeground(_ scene: UIScene) {
        host?.willEnterForeground()
    }

    /// Control Center, the notification shade, the app switcher, and every way into the
    /// background pass through here first: game input stops and whatever is held is released
    /// (`photon_mobile_set_active`). The background's own handling still follows. No audio
    /// retry here: resigning is how an incoming call's interruption starts, and the session is
    /// on its way out anyway.
    func sceneWillResignActive(_ scene: UIScene) {
        photon_mobile_set_active(false)
    }

    func sceneDidBecomeActive(_ scene: UIScene) {
        photon_mobile_set_active(true)
        AudioSession.shared.retryIfNeeded()
    }

    func sceneDidDisconnect(_ scene: UIScene) {
        host?.terminate()
    }

    func scene(
        _ scene: UIScene, willConnectTo session: UISceneSession,
        options connectionOptions: UIScene.ConnectionOptions
    ) {
        guard let scene = scene as? UIWindowScene else { return }
        let window = HostWindow(windowScene: scene)
        window.rootViewController = HostViewController()
        window.makeKeyAndVisible()
        self.window = window
    }
}

/// The app's window. On tvOS it gives the remote's Menu to the system when the app has nothing
/// left to go back to (`photon_mobile_back_leaves_app`: the first screen, or Home with no
/// history), so Back there leaves the app for the Home screen, as every tvOS app's does.
///
/// gpui-ios's view takes every press it is sent (Menu becomes `escape`) and never passes one on,
/// so a Menu press at the root would otherwise stop there and do nothing. Here such a press,
/// from its beginning to its end, is sent to the root view controller instead of the focused
/// view; the controller does not handle it, so it travels up the responder chain unhandled, and
/// an unhandled Menu press is the system's. Anywhere else Menu reaches GPUI as before.
final class HostWindow: UIWindow {
    /// The Menu presses being handed to the system: their later phases follow the first.
    private var toSystem = Set<ObjectIdentifier>()

    override func sendEvent(_ event: UIEvent) {
        #if os(tvOS)
            if let presses = event as? UIPressesEvent, let root = rootViewController,
                handOver(presses, to: root)
            {
                return
            }
        #endif
        super.sendEvent(event)
    }

    #if os(tvOS)
        /// Whether `event` is a lone Menu press for the system, sent to `root` here.
        private func handOver(_ event: UIPressesEvent, to root: UIViewController) -> Bool {
            let presses = event.allPresses
            guard presses.count == 1, let press = presses.first, press.type == .menu else {
                return false
            }
            let id = ObjectIdentifier(press)
            switch press.phase {
            case .began:
                guard photon_mobile_back_leaves_app() else { return false }
                toSystem.insert(id)
                NSLog("photon-host: Menu at the app's root -> the system")
                root.pressesBegan(presses, with: event)
            case .changed, .stationary:
                guard toSystem.contains(id) else { return false }
                root.pressesChanged(presses, with: event)
            case .ended:
                guard toSystem.remove(id) != nil else { return false }
                root.pressesEnded(presses, with: event)
            case .cancelled:
                guard toSystem.remove(id) != nil else { return false }
                root.pressesCancelled(presses, with: event)
            @unknown default:
                return false
            }
            return true
        }
    #endif
}
