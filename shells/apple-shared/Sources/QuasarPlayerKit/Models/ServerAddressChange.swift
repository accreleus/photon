import Foundation

/// Changing a server entry's address without handing the old address's secrets or trust to the
/// new one (ACC-131, PR #305 review, High).
///
/// What a server entry stores (its bearer token, its saved password, its pinned certificate and
/// its LAN-only HTTP acknowledgement) was issued by, or granted for, one origin: scheme, host and
/// port. The app restores a stored sign-in as soon as a server's player is rebuilt, so an address
/// edit that moved first and cleaned up later would send server A's token and password to server B
/// (in clear, for `http://` to another host). When the origin changes, this therefore:
///
/// 1. deletes the stored token and the saved password,
/// 2. replaces the security policy (by default with none: no pin, no acknowledgement),
/// 3. checks that no sign-in reappeared in the meantime (a sign-in finishing on the old player
///    could have just stored one), and only then
/// 4. moves the address.
///
/// Any failure stops before step 4, so the address is never changed with secrets still attached.
/// A change that keeps the origin (spelling, a trailing slash) only moves the address.
///
/// Both shells' `AppState.updateServer` go through this, the Settings address edit and the login
/// screen's switch to HTTPS alike (`HTTPSSwitch` adds only its leaf pin). Tested through the
/// injected `Steps` in `CertificateReviewSafetyTests`.
public enum ServerAddressChange {
    public enum Failure: Error, Equatable {
        /// The stored token or saved password could not be deleted, or one reappeared. The address
        /// was not changed.
        case couldNotClearSignIn
        /// The new security policy could not be saved. The address was not changed; the old
        /// sign-in is already gone.
        case couldNotSavePolicy
        /// A sign-in or restore is in flight; it could store a token for the old origin after the
        /// cleanup. Try again once it finishes.
        case busy

        public var message: String {
            switch self {
            case .couldNotClearSignIn:
                return "Could not remove this server's saved sign-in, so the address was not changed. Try again."
            case .couldNotSavePolicy:
                return "Could not save this server's security settings, so the address was not changed. Try again."
            case .busy:
                return "Wait for the current sign-in to finish, then try again."
            }
        }
    }

    /// The side effects, injectable so the order can be tested without a Keychain.
    public struct Steps {
        public var deleteStoredToken: () async -> Bool
        public var deleteSavedCredentials: () async -> Bool
        public var saveSecurityPolicy: (Keychain.SecurityPolicy) async -> Bool
        /// Whether a token or saved password is stored for the server right now.
        public var hasStoredSignIn: () async -> Bool
        /// Changes the server entry's address, which rebuilds its player and restores its sign-in.
        public var applyAddress: @MainActor (String) -> Void

        public init(
            deleteStoredToken: @escaping () async -> Bool,
            deleteSavedCredentials: @escaping () async -> Bool,
            saveSecurityPolicy: @escaping (Keychain.SecurityPolicy) async -> Bool,
            hasStoredSignIn: @escaping () async -> Bool,
            applyAddress: @escaping @MainActor (String) -> Void
        ) {
            self.deleteStoredToken = deleteStoredToken
            self.deleteSavedCredentials = deleteSavedCredentials
            self.saveSecurityPolicy = saveSecurityPolicy
            self.hasStoredSignIn = hasStoredSignIn
            self.applyAddress = applyAddress
        }

        /// The real steps for server `id`: its Keychain items, then `applyAddress`.
        public static func keychain(server id: UUID, applyAddress: @escaping @MainActor (String) -> Void) -> Steps {
            Steps(
                deleteStoredToken: { await Keychain.deleteAsync(server: id) == nil },
                deleteSavedCredentials: { await Keychain.deleteCredentialsAsync(server: id) == nil },
                saveSecurityPolicy: { await Keychain.saveSecurityPolicyAsync($0, server: id) == nil },
                hasStoredSignIn: { await Keychain.hasSignInAsync(server: id) },
                applyAddress: applyAddress
            )
        }
    }

    /// Whether `old` and `new` name different origins. Anything that does not parse as a server
    /// address counts as different, so an unreadable address never keeps its secrets.
    public static func changesOrigin(from old: String, to new: String) -> Bool {
        guard let a = try? TransportSecurity.serverURL(old),
              let b = try? TransportSecurity.serverURL(new)
        else { return true }
        func origin(_ url: URL) -> (String, String, Int)? {
            guard let scheme = url.scheme?.lowercased(), let host = url.host?.lowercased() else { return nil }
            let port = url.port ?? (scheme == "https" ? 443 : 80)
            return (scheme, host, port)
        }
        guard let left = origin(a), let right = origin(b) else { return true }
        return left != right
    }

    /// Move a server from `old` to `new`, cleaning up first when the origin changes. Returns `nil`
    /// on success.
    ///
    /// - Parameters:
    ///   - newPolicy: the security policy the new origin starts with. `.none` for an ordinary
    ///     edit; the HTTPS switch passes the leaf the player just compared.
    ///   - isBusy: whether a sign-in or restore is in flight right now. Refused if so.
    public static func perform(
        from old: String,
        to new: String,
        newPolicy: Keychain.SecurityPolicy = .none,
        isBusy: Bool,
        steps: Steps
    ) async -> Failure? {
        guard changesOrigin(from: old, to: new) else {
            await steps.applyAddress(new)
            return nil
        }
        guard !isBusy else { return .busy }
        guard await steps.deleteStoredToken(), await steps.deleteSavedCredentials() else {
            return .couldNotClearSignIn
        }
        guard await steps.saveSecurityPolicy(newPolicy) else { return .couldNotSavePolicy }
        // Right before the move: nothing may have been stored again for the old origin.
        guard !(await steps.hasStoredSignIn()) else { return .couldNotClearSignIn }
        await steps.applyAddress(new)
        return nil
    }
}

/// The login screen's switch from a plain-HTTP address to an HTTPS one the player typed: an
/// address change (`ServerAddressChange`, through `AppState.updateServer`) whose new origin
/// starts with the leaf the player compared pinned, and nothing else.
public enum HTTPSSwitch {
    /// Only the exact certificate the player compared, a leaf, may be pinned by a switch.
    public static func policy(pinning pin: PinnedCertificate) -> Keychain.SecurityPolicy? {
        guard pin.kind == .leaf else { return nil }
        return Keychain.SecurityPolicy(allowsInsecureHTTP: false, insecureHTTPAcknowledgedAt: nil, pinnedCertificate: pin)
    }

    public static let notALeafPinMessage =
        "Only the server's own certificate can be trusted when switching to HTTPS."
}
