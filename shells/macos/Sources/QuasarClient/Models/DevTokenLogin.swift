#if DEBUG || PHOTON_DEV_TOOLS
import Foundation
import QuasarPlayerKit

/// Development-only auto-login for unattended verification against a live test rig — see
/// AGENTS.md "Live test rigs" and `scripts/dev/rig-dev-login.sh`. Compiled in only for a DEBUG build
/// or when `scripts/dev/dev-app.sh` (never `scripts/release/package-macos.sh`) defines `PHOTON_DEV_TOOLS` —
/// see `Package.swift`'s `photonDevToolsSwiftSettings`. This file, and everything it does, is
/// entirely absent from a shipped/notarized build.
///
/// Activated only when ALL THREE of `PHOTON_DEV_API` / `PHOTON_DEV_TOKEN` /
/// `PHOTON_DEV_TLS_SHA256` are present in the environment. There is **no trust-on-first-contact**
/// here (an earlier design for this feature was declined on exactly that basis — see PR #84): the
/// certificate the control plane presents is fetched via the existing `ServerCertificateFetcher`
/// — the same code path the add-server "trust this certificate" UI uses — and pinned only if one
/// of the presented certificates' SHA-256 fingerprint EXACTLY matches `PHOTON_DEV_TLS_SHA256`. That
/// expected value comes from an independent, out-of-band TLS handshake the *verification
/// operator's own machine* performs directly against the rig (`scripts/dev/rig-dev-login.sh`'s
/// `openssl s_client`) — never from anything this app or the server claims about itself. If no
/// presented certificate matches, the dev login is aborted with a clear `stderr` message and the
/// app falls through to the normal sign-in UI; an unrecognized certificate is never trusted.
enum DevTokenLogin {
    /// The dev-injected server's id, if this run created one — remembered so
    /// `removeInjectedServerOnTerminate` cleans up ONLY that entry, never a pre-existing
    /// player-created server that happens to share the same URL.
    @MainActor private static var injectedServerId: UUID?

    private static func log(_ message: String) {
        FileHandle.standardError.write(Data("photon-dev-login: \(message)\n".utf8))
    }

    /// Attempt the dev login. No-op (returns immediately, no side effects) unless all three env
    /// vars are present. Call once, early in app launch — `QuasarClientApp.init()`, NOT
    /// `PhotonAppDelegate.applicationDidFinishLaunching` (that callback is not reliably delivered
    /// by this hand-assembled SwiftPM app — see the comment at the `init()` call site) — before
    /// the normal login UI would otherwise be shown.
    @MainActor
    static func attemptIfConfigured(appState: AppState, servers: ServerStore) async {
        let environment = ProcessInfo.processInfo.environment
        guard let apiRaw = environment["PHOTON_DEV_API"],
              let token = environment["PHOTON_DEV_TOKEN"],
              let expectedSHA256 = environment["PHOTON_DEV_TLS_SHA256"]
        else { return }

        guard let baseURL = try? TransportSecurity.serverURL(apiRaw) else {
            log("aborted — PHOTON_DEV_API ('\(apiRaw)') is not a valid HTTP(S) server URL")
            return
        }

        let presented: [PresentedCertificate]
        do {
            presented = try await ServerCertificateFetcher.fetchChain(host: baseURL)
        } catch {
            log("aborted — could not fetch \(baseURL.absoluteString)'s TLS certificate chain (\(error))")
            return
        }

        let expected = expectedSHA256.lowercased()
        guard let matchedLeaf = presented.first(where: { $0.sha256Fingerprint == expected }) else {
            log(
                "aborted — no certificate presented by \(baseURL.absoluteString) matched " +
                "PHOTON_DEV_TLS_SHA256 (expected \(expected)); refusing to trust an unverified certificate"
            )
            return
        }

        let entry = ServerEntry(name: "Dev (rig)", url: baseURL.absoluteString)
        servers.add(entry)
        injectedServerId = entry.id

        // Pin the verified certificate through the exact same Keychain.SecurityPolicy path any
        // player-initiated "Trust this certificate" action uses (SH-06) — no separate/weaker
        // storage for a dev-injected pin.
        guard servers.setPinnedCertificate(matchedLeaf.asPin(), id: entry.id) else {
            log("aborted — could not persist the certificate pin to the Keychain")
            servers.remove(id: entry.id)
            injectedServerId = nil
            return
        }

        // Bearer token via the normal per-server Keychain path (unrelated to the SH-01/SH-06
        // security policy above) — never logged, never printed, never written anywhere else.
        // The rig mints the token out of band and does not tell us when it expires; the policy
        // treats an unknown expiry as "the server declared none".
        Keychain.saveToken(.init(accessToken: token, expiresAtUnixMs: nil), server: entry.id)

        await appState.signInWithStoredToken(server: entry)
        log("signed in to \(baseURL.absoluteString) as a dev-injected server")
    }

    /// Remove the dev-injected server and its Keychain items (token + security policy — see
    /// `ServerStore.remove(id:)`) on app termination. No-op if this run never created one, or
    /// already cleaned up.
    @MainActor
    static func removeInjectedServerOnTerminate(servers: ServerStore) {
        guard let id = injectedServerId else { return }
        injectedServerId = nil
        servers.remove(id: id)
        log("removed dev-injected server \(id) and its Keychain items on termination")
    }
}
#endif
