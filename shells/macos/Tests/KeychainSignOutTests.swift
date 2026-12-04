import Foundation

/// Self-test for the sign-out Keychain invariant (NCR-09 item 4, PR #107 review item 3): signing
/// out must drop the bearer token and saved credentials but must NOT touch the per-server security
/// policy (SH-01 HTTP acknowledgement + SH-06 certificate pin) — a player who re-signs-in to the
/// same server should not have to re-acknowledge plain HTTP or re-trust a pinned certificate.
///
/// `AppState.logout()`/`signOut(server:)` only ever call `Keychain.delete`/`deleteCredentials`
/// (never `deleteSecurityPolicy`) — this test exercises `Keychain` directly against real Keychain
/// items (a throwaway server id, cleaned up unconditionally) to prove that invariant holds at the
/// storage layer, independent of whether some future edit to AppState happens to also call
/// `deleteSecurityPolicy` by accident.
@main
enum KeychainSignOutTests {
    static func main() {
        let serverId = UUID()
        defer {
            // Unconditional cleanup — this must never leave a stray Keychain item behind even if
            // an assertion below fails.
            Keychain.delete(server: serverId)
            Keychain.deleteCredentials(server: serverId)
            Keychain.deleteSecurityPolicy(server: serverId)
        }

        let token = Keychain.StoredToken(accessToken: "test-access-token", expiresAtUnixMs: 1_893_456_000_000)
        let credentials = Keychain.Credentials(email: "player@example.com", password: "hunter2")
        var policy = Keychain.SecurityPolicy()
        policy.allowsInsecureHTTP = true
        policy.insecureHTTPAcknowledgedAt = Date(timeIntervalSince1970: 1_700_000_000)
        policy.pinnedCertificate = PinnedCertificate(
            derData: Data("fake-der-bytes-for-a-self-test".utf8),
            subject: "CN=rig.quasar.test", issuer: "CN=rig.quasar.test", notAfter: nil
        )

        precondition(Keychain.saveToken(token, server: serverId) == nil, "saveToken must succeed")
        precondition(Keychain.saveCredentials(credentials, server: serverId) == nil, "saveCredentials must succeed")
        precondition(Keychain.saveSecurityPolicy(policy, server: serverId) == nil, "saveSecurityPolicy must succeed")

        precondition(Keychain.loadToken(server: serverId) == token)
        precondition(Keychain.loadCredentials(server: serverId) == credentials)
        precondition(Keychain.loadSecurityPolicy(server: serverId) == policy)

        // The sign-out path: exactly what AppState.logout()/signOut(server:) call. Deliberately
        // NOT Keychain.deleteSecurityPolicy — that only fires from ServerStore.remove(id:) /
        // removeAsync(id:), when the whole server entry is deleted.
        Keychain.delete(server: serverId)
        Keychain.deleteCredentials(server: serverId)

        precondition(Keychain.loadToken(server: serverId) == nil, "sign-out must drop the token")
        precondition(Keychain.loadCredentials(server: serverId) == nil, "sign-out must drop credentials")
        precondition(
            Keychain.loadSecurityPolicy(server: serverId) == policy,
            "sign-out must NOT touch the security policy (HTTP ack + certificate pin)"
        )
        precondition(!Keychain.hasSignIn(server: serverId), "hasSignIn must be false once both are dropped")

        print("==> KeychainSignOutTests: all checks passed")
    }
}
