import Foundation
import QuasarPlayerKit

/// User-facing settings persisted across launches. Non-secret, so `UserDefaults` is the right
/// store. The control-plane endpoints live in `ServerStore` (spec §3.2 — server list, one active);
/// tokens live in the Keychain, keyed per server.
final class Settings: ObservableObject {
    private static let requestHighProfileKey = "quasar.requestHighProfile"
    private static let inputTraceKey = "quasar.inputTrace"
    private static let hudShowSignalKey = "quasar.hud.showSignal"
    private static let hudShowFrameRateKey = "quasar.hud.showFrameRate"

    /// **Debug toggle (default off) — P1 Path A.** When on, the native client requests H.264
    /// **High** at launch via the `stream.h264_profile` override. High decodes in hardware here
    /// (VideoToolbox; the browser is hard-capped at constrained-baseline), so it is a native-only
    /// quality lever. CAVEAT: the server treats any `stream` override as explicit, which
    /// **bypasses the SPT-07 session envelope** (safe_ceiling + playout0 bump) and the SPT-06
    /// cert cap for that session — fine on LAN/controlled rigs, riskier on hostile networks. The
    /// envelope-preserving convergence (High via the profile path) is a control-plane change
    /// (Path B). See `docs/phase9/SPT-native-audit.md`.
    @Published var requestHighProfile: Bool {
        didSet { UserDefaults.standard.set(requestHighProfile, forKey: Self.requestHighProfileKey) }
    }

    /// Opt-in input-jitter instrumentation (`protocol/input.md` additive amendment, 2026-06).
    /// When on, the client stamps every relative-mouse (`mm`) message with a per-session
    /// monotonic `seq` counter and a client monotonic-ms `tc` timestamp for send/receive
    /// correlation on the agent. The agent only consumes these when it has
    /// `QUASAR_INPUT_TRACE=1` set; both sides must be on for the trace to land. Off by default
    /// (the extra fields are harmless but add wire bytes at mouse-event rate). Mirrors the web
    /// client's `?itrace=1` → `INPUT_TRACE` pattern.
    @Published var inputTraceEnabled: Bool {
        didSet { UserDefaults.standard.set(inputTraceEnabled, forKey: Self.inputTraceKey) }
    }

    /// UI-parity item 7: whether the in-session HUD's rest pill shows the connection-quality
    /// signal glyph -- a user profile preference (`body[data-off~="signal"] .v-signal{display:
    /// none}` in the mock), not a dev toggle. Defaults to `true` (shown), so a fresh install with
    /// no stored preference reads as "signal on" rather than silently hiding it.
    @Published var hudShowSignal: Bool {
        didSet { UserDefaults.standard.set(hudShowSignal, forKey: Self.hudShowSignalKey) }
    }

    /// UI-parity item 7: whether the rest pill shows the live frame-rate readout
    /// (`body[data-off~="metrics"] .v-metrics{display:none}`). Defaults to `true`.
    @Published var hudShowFrameRate: Bool {
        didSet { UserDefaults.standard.set(hudShowFrameRate, forKey: Self.hudShowFrameRateKey) }
    }

    /// Stable, privacy-preserving per-device id for the capability report (`native-client.md`
    /// `device_key`). Non-secret — it mirrors the web probe's localStorage UUID, is generated
    /// once and persisted, and is **not** derived from hardware. Clearing app data yields a new
    /// id (a new `user_devices` row), which is acceptable best-effort device grouping.
    ///
    /// nil when the vault could not be read at launch and nothing is persisted yet; never a
    /// made-up value. `PlayerRuntime` re-asks `deviceKeyResolver` right before sign-in.
    let deviceKey: String?
    let deviceKeyResolver: @Sendable () -> String? = {
        DeviceKeyStore.resolve(legacyDefaultsKey: DeviceKeyStore.sharedLegacyDefaultsKey)
    }

    init() {
        self.requestHighProfile = UserDefaults.standard.bool(forKey: Self.requestHighProfileKey)
        self.inputTraceEnabled = UserDefaults.standard.bool(forKey: Self.inputTraceKey)
        // `.bool(forKey:)` defaults to `false` for an absent key -- these two default to `true`
        // (shown), so read the stored object explicitly and fall back only when it is genuinely
        // absent, not merely `false`-shaped.
        self.hudShowSignal = UserDefaults.standard.object(forKey: Self.hudShowSignalKey) as? Bool ?? true
        self.hudShowFrameRate = UserDefaults.standard.object(forKey: Self.hudShowFrameRateKey) as? Bool ?? true
        // Keychain-backed; moves a pre-ACC-127 UserDefaults value across on first launch.
        self.deviceKey = DeviceKeyStore.resolve(legacyDefaultsKey: DeviceKeyStore.sharedLegacyDefaultsKey)
    }
}
