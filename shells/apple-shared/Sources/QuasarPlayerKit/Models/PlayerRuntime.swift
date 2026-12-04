import Foundation
import QuasarCore
import QuartzCore

/// Owns one `FfiPlayer` — the shared policy object — and keeps every call to it off the main
/// actor (SH-03).
///
/// `FfiPlayer.dispatch` holds the policy lock across blocking HTTP (that is the design: the shell's
/// transport is synchronous), so dispatching from the main actor would park the UI for a network
/// round trip. Every action therefore runs on one serial queue, which also gives actions a single
/// deterministic order — the heartbeat can never interleave with a launch.
///
/// The two hot paths deliberately do **not** go through that queue: `sendInput` and the present
/// tick reach the policy's lock-free sinks directly, because a mouse sample or a vsync that queued
/// behind an in-flight launch is exactly the stall those sinks exist to prevent (P92-1).
public final class PlayerRuntime: @unchecked Sendable {
    /// The policy object. Exposed for the input and present hot paths only; every semantic action
    /// goes through `dispatch`.
    public var player: FfiPlayer {
        stateLock.lock(); defer { stateLock.unlock() }
        return currentPlayer
    }
    private let stateLock = NSLock()
    private var currentPlayer: FfiPlayer
    private var currentTrust: FfiTrustPolicy
    /// nil until a key has been resolved. The core omits `device_key` from login when it is
    /// nil, so a launch with an unreadable vault signs in without one rather than inventing one.
    private var deviceKey: String?
    private let deviceKeyResolver: (@Sendable () -> String?)?
    private let queue: DispatchQueue
    private let transport: PlayerTransport
    /// The server origin every relative artwork URL (`FfiLibraryItem.coverUrl`/`heroUrl`) is
    /// resolved against — see `ArtworkURLResolver`. The same string `transport` resolves every
    /// request path against, so art and API calls can never disagree about which server they mean.
    private let baseURL: String

    /// `deviceKey` may be nil when the vault could not be read at construction (locked device,
    /// prewarm launch). `deviceKeyResolver` is asked again right before each sign-in while the key
    /// is still nil; if it yields one and no session is live, the player is rebuilt with it (see
    /// `refreshDeviceKeyBeforeLogin`; callers re-read `player` after sign-in). Never pass an
    /// unpersisted, made-up key.
    public init(
        baseURL: String,
        deviceKey: String?,
        deviceKeyResolver: (@Sendable () -> String?)? = nil,
        securityPolicy: Keychain.SecurityPolicy
    ) {
        let transport = PlayerTransport(
            baseURL: baseURL,
            allowsInsecureHTTP: securityPolicy.allowsInsecureHTTP,
            pinnedCertificate: securityPolicy.pinnedCertificate
        )
        self.transport = transport
        self.baseURL = baseURL
        // #102: the same per-server trust the control-plane transport above enforces, handed to
        // the policy so the engine's signaling socket enforces it too. One `PlayerRuntime` is
        // built per server, so this is exactly the right scope for it — a server switch builds a
        // new player with that server's policy, and no session can arrive with different trust.
        let trust = Self.trust(transport: transport, policy: securityPolicy)
        self.currentTrust = trust
        self.deviceKey = deviceKey
        self.deviceKeyResolver = deviceKeyResolver
        self.currentPlayer = Self.makePlayer(transport: transport, deviceKey: deviceKey, trust: trust)
        self.queue = DispatchQueue(label: "com.quasar.photon.player", qos: .userInitiated)
    }


    /// The one place this shell builds the core's trust policy, so construction, the sign-in
    /// device-key rebuild (which reuses `currentTrust`) and `updateSecurityPolicy` can never
    /// disagree.
    ///
    /// `serverUrl` is read from the transport itself (`PlayerTransport.baseUrl()`), never passed
    /// in separately, so the declaration and the address the transport actually talks to cannot
    /// disagree by construction (ACC-131). The core checks it again: it permits credentials only
    /// when `serverUrl` and the transport's reported base name the same `https://` origin. On any
    /// other address sign-in, registration and password change are refused locally with
    /// `HttpsRequired`, whatever `allowsInsecureHttp` says (amendment 50, ACC-128). The LAN
    /// acknowledgement gates `ws://` signaling only.
    static func trust(transport: PlayerTransport, policy: Keychain.SecurityPolicy) -> FfiTrustPolicy {
        FfiTrustPolicy(
            serverUrl: transport.baseUrl(),
            pin: pin(for: policy.pinnedCertificate),
            allowsInsecureHttp: policy.allowsInsecureHTTP
        )
    }

    /// The trust policy the live player was last given. Internal, for the self-test that checks
    /// its `serverUrl` against the transport's base (`PlayerRuntimeTrustTests`).
    var declaredTrust: FfiTrustPolicy {
        stateLock.lock(); defer { stateLock.unlock() }
        return currentTrust
    }

    /// The transport's base URL. Internal, for the same self-test.
    var transportBaseURL: String { transport.baseUrl() }

    /// The single construction site for the underlying `FfiPlayer`, used by `init` and by the
    /// sign-in device-key refresh, so anything wired into a player (trust, credential guard, ...)
    /// is wired in one place.
    private static func makePlayer(transport: PlayerTransport, deviceKey: String?, trust: FfiTrustPolicy) -> FfiPlayer {
        FfiPlayer(transport: transport, deviceKey: deviceKey, trust: trust)
    }

    /// The pin the core should enforce for a stored certificate, from the player's own choice
    /// (issue #154) — `PinnedCertificate.kind` records *how* they meant the reviewed certificate
    /// to be used, not just what it was, since treating every stored certificate as a CA would
    /// break the ordinary case (webpki rejects a leaf that carries no `basicConstraints`).
    private static func pin(for certificate: PinnedCertificate?) -> FfiServerPin? {
        guard let certificate else { return nil }
        switch certificate.kind {
        case .leaf: return .leaf(sha256Hex: certificate.sha256Fingerprint)
        case .ca: return .ca(der: certificate.derData)
        }
    }

    /// Apply one action and return the resulting snapshot. Suspends rather than blocks: the caller
    /// is the main actor, and the work happens on the serial queue.
    ///
    /// Every snapshot leaving here has had `ArtworkURLResolver` run over its library — the one
    /// choke point both `AppState`s (macOS, iOS) dispatch actions through, so no view has to know
    /// the control plane ever emitted a relative URL. The one-line info log of relative/absolute/
    /// missing counts fires only for `.loadLibrary` itself, so a fresh load logs exactly once
    /// rather than on every heartbeat tick that happens to carry the same library forward.
    public func dispatch(_ action: FfiPlayerAction) async -> FfiPlayerState {
        let logArtworkCounts = Self.isLoadLibrary(action)
        return await withCheckedContinuation { continuation in
            queue.async { [baseURL] in
                if Self.needsDeviceKey(action) { self.refreshDeviceKeyBeforeLogin() }
                let player = self.player
                let raw: FfiPlayerState
                do {
                    raw = try player.dispatch(action: action)
                } catch {
                    // A malformed action is a programming error in the shell, not something the
                    // player can act on. Report the unchanged snapshot and log it rather than
                    // inventing a user-facing failure the policy never produced.
                    NSLog("player: rejected action \(action): \(error)")
                    raw = player.state()
                }
                continuation.resume(
                    returning: Self.resolvingArtwork(in: raw, origin: baseURL, logIfLoaded: logArtworkCounts)
                )
            }
        }
    }

    private static func needsDeviceKey(_ action: FfiPlayerAction) -> Bool {
        switch action {
        case .signIn, .restoreSession: return true
        default: return false
        }
    }

    /// Runs on `queue`, right before `.signIn` / `.restoreSession`. Re-resolves a still-missing
    /// device key and, if it resolves, replaces the player with one built with it.
    ///
    /// **Callers must re-read `runtime.player` after a `.signIn` / `.restoreSession` dispatch**:
    /// anything bound to the previous `FfiPlayer` (a weak reference in `MediaSessionController`, a
    /// Metal layer attachment, present pacing) does not follow the swap. To keep that safe the swap
    /// happens only while the old player is pre-session (no active session, no attached layer, so
    /// no live stream); otherwise the login goes out without a key and that is logged. If the
    /// vault is still unreadable the login also proceeds without one.
    private func refreshDeviceKeyBeforeLogin() {
        stateLock.lock()
        let needs = deviceKey == nil
        let old = currentPlayer
        stateLock.unlock()
        guard needs, let key = deviceKeyResolver?() else { return }
        guard old.state().session == nil, attachedLayer == nil else {
            NSLog("device_key: key resolved but a session is live; logging in without it this time")
            return
        }
        old.cancelInFlightLaunch()
        stateLock.lock()
        defer { stateLock.unlock() }
        guard deviceKey == nil else { return }
        deviceKey = key
        currentPlayer = Self.makePlayer(transport: transport, deviceKey: key, trust: currentTrust)
    }

    private static func isLoadLibrary(_ action: FfiPlayerAction) -> Bool {
        if case .loadLibrary = action { return true }
        return false
    }

    /// Rewrite `state.library`'s relative artwork URLs against `origin` (`ArtworkURLResolver`),
    /// logging once, at info level, when `logIfLoaded` is set and the library came back `.ready`.
    /// A no-op — no allocation, no log — for every other library state (`.unloaded`, `.loading`,
    /// `.failed`), and for `.ready` when `logIfLoaded` is false (every non-load dispatch and every
    /// plain `snapshot()` read).
    private static func resolvingArtwork(
        in state: FfiPlayerState,
        origin: String,
        logIfLoaded: Bool
    ) -> FfiPlayerState {
        guard case let .ready(items, loadedAtUnixMs) = state.library else { return state }
        let (resolvedItems, counts) = ArtworkURLResolver.resolveLibrary(items, origin: origin)
        if logIfLoaded {
            NSLog(
                "player: library artwork urls — \(counts.absolute) absolute, "
                    + "\(counts.relative) relative, \(counts.missing) missing"
            )
        }
        var next = state
        next.library = .ready(items: resolvedItems, loadedAtUnixMs: loadedAtUnixMs)
        return next
    }

    public func supportedLaunchCodecs() async -> [FfiCodec] {
        await withCheckedContinuation { continuation in
            queue.async { [player] in continuation.resume(returning: player.supportedLaunchCodecs()) }
        }
    }

    public func supportedLaunchHeight(codec: FfiCodec?) async -> UInt32 {
        await withCheckedContinuation { continuation in
            queue.async { [player] in continuation.resume(returning: player.supportedLaunchHeight(codec: codec)) }
        }
    }

    /// Post this device's capability report. Native profile lift needs a stored probe, so a client
    /// that never calls this is silently floored to constrained baseline.
    public func reportCapabilities(_ probe: FfiDeviceProbe) async -> FfiPlayerState {
        await withCheckedContinuation { continuation in
            queue.async { [player] in
                continuation.resume(returning: player.reportCapabilities(probe: probe))
            }
        }
    }

    /// The last snapshot the policy published.
    ///
    /// Safe from the main actor: the policy publishes state behind its own lock, separate from the
    /// one `dispatch` holds across blocking HTTP, so this never waits on a control-plane call.
    public func snapshot() -> FfiPlayerState {
        Self.resolvingArtwork(in: player.state(), origin: baseURL, logIfLoaded: false)
    }

    /// Build the diagnostic bundle (NCR-15). Off the main actor like every other call into the
    /// policy lock -- `build_diagnostics` dispatches an action internally, so it is exactly as
    /// blocking as any other dispatch, even though nothing it does touches the network.
    public func buildDiagnostics() async -> FfiDiagnosticBundle {
        await withCheckedContinuation { continuation in
            queue.async { [player] in
                continuation.resume(returning: player.buildDiagnostics())
            }
        }
    }

    /// The bearer token to persist, read after a sign-in or restore succeeds. Lock-free, like
    /// `snapshot()`: it is published by the same dispatch that minted it.
    public func sessionToken() -> FfiSessionToken? {
        player.sessionToken()
    }

    /// Hand the shell's `CAMetalLayer` to the policy.
    ///
    /// Queued rather than called directly: attaching a surface takes the policy lock, which a
    /// heartbeat may be holding across an HTTP call, and this is invoked from the view layer.
    public func attachMetalLayer(pointer: UInt64, widthPx: UInt32, heightPx: UInt32) {
        queue.async { [player] in
            player.attachMetalLayer(layerPtr: pointer, widthPx: widthPx, heightPx: heightPx)
        }
    }

    /// The layer whose pointer the policy last recorded. Only touched on `queue`.
    private var attachedLayer: CAMetalLayer?

    /// Hand the shell's `CAMetalLayer` to the policy and keep it alive for as long as the policy
    /// may still hold its pointer.
    ///
    /// The policy records a raw pointer and only retains the layer when the engine configures
    /// against it, which can be much later. A session view that goes away in between (a launch the
    /// server refuses or fails dismisses it at once, while this call is still queued behind that
    /// launch) would otherwise leave the policy pointing at a freed layer. The runtime therefore
    /// owns the most recently attached layer until a newer one replaces it.
    public func attachMetalLayer(_ layer: CAMetalLayer, widthPx: UInt32, heightPx: UInt32) {
        let pointer = UInt64(UInt(bitPattern: Unmanaged.passUnretained(layer).toOpaque()))
        let retained = Unmanaged.passRetained(layer)
        queue.async { [weak self, player] in
            let layer = retained.takeRetainedValue()
            let previous = self?.attachedLayer
            self?.attachedLayer = layer
            player.attachMetalLayer(layerPtr: pointer, widthPx: widthPx, heightPx: heightPx)
            // A view-backed layer is released on the main thread, where its view lived.
            if let previous, previous !== layer {
                let released = Unmanaged.passRetained(previous)
                DispatchQueue.main.async { released.release() }
            }
        }
    }

    /// Cancel a launch that is still in flight. Safe from the main actor while the serial queue is
    /// blocked inside that very launch — which is the point.
    public func cancelInFlightLaunch() {
        player.cancelInFlightLaunch()
    }

    /// Best-effort server-side teardown for a session the app is quitting on top of
    /// (CONNECT-SPEC step 11: "a launch the user abandons must still be deleted"). `Player::stop`
    /// issues the `DELETE` synchronously — the control transport is blocking by design — so
    /// dispatching `.stop` here is the DELETE; this just has to survive long enough for it to
    /// land.
    ///
    /// Synchronous and bounded by `timeout`, not `async`: this runs from
    /// `NSApplication.willTerminateNotification`, which gives the process no way to defer exiting
    /// for a suspended `Task`. Bounded because quitting cannot wait forever on a network call —
    /// past `timeout` this gives up and lets the process exit anyway; the server's own reaper is
    /// the backstop for whatever the wait did not cover, same as any other unconfirmed release.
    public func stopForTermination(timeout: TimeInterval) {
        let semaphore = DispatchSemaphore(value: 0)
        queue.async { [player] in
            _ = try? player.dispatch(action: .stop)
            semaphore.signal()
        }
        _ = semaphore.wait(timeout: .now() + timeout)
    }

    /// The last transport-level failure, so the add-server flow can tell an untrusted certificate
    /// from any other unreachable server (SH-06).
    public var lastTransportFailure: ControlTransport.Failure? { transport.lastTransportFailure }

    /// Push a changed acknowledgement or pin into the live transport (SH-01/SH-06).
    public func updateSecurityPolicy(_ policy: Keychain.SecurityPolicy) {
        transport.updateSecurityPolicy(
            allowsInsecureHTTP: policy.allowsInsecureHTTP,
            pinnedCertificate: policy.pinnedCertificate
        )
        // #102: the engine owns the signaling socket, so it needs the same update. Without this
        // the two halves diverge the moment a policy changes — and in the direction that matters:
        // revoking a pin or clearing the acknowledgement would stop the transport trusting the
        // server while the engine went on accepting it for the life of this runtime.
        //
        // Applies to the next attach. A session that is already streaming keeps the policy it
        // connected under, so a revocation meant to cut a live session off must end it too.
        let trust = Self.trust(transport: transport, policy: policy)
        stateLock.lock()
        currentTrust = trust
        let live = currentPlayer
        stateLock.unlock()
        live.updateTrust(trust: trust)
    }
}

extension FfiPlaybackPhase {
    /// Mirrors `PlaybackPhase::is_terminal` in the shared policy (`core/src/player.rs`): a session
    /// already in one of these phases holds no server-side reservation `stop` needs to release,
    /// so callers that only care about "is there still something to tear down" — like quit —
    /// can skip dispatching `.stop` at all.
    public var isTerminal: Bool {
        switch self {
        case .stopped, .failed, .rejected, .takenOver: return true
        default: return false
        }
    }
}
