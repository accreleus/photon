import Foundation

/// Self-test for ACC-135: dev builds namespace every Keychain service name; release builds keep the
/// exact current names. Pure name logic only -- never touches the real vault. Compiled twice by
/// scripts/check/swift-tests.sh: `plain` (release configuration, no PHOTON_DEV_TOOLS) and
/// `plain-dev` (-D PHOTON_DEV_TOOLS).

@main
struct KeychainNamespaceTests {
    static let release = KeychainNamespace.Names(
        token: "com.quasar.photon.token",
        credentials: "com.quasar.photon.credentials",
        securityPolicy: "com.quasar.photon.securitypolicy",
        deviceKey: "com.quasar.photon.devicekey")

    static func all(_ n: KeychainNamespace.Names) -> [String] {
        [n.token, n.credentials, n.securityPolicy, n.deviceKey]
    }

    static func main() {
        // Set before the first read of `active`, which is a lazily-initialised static.
        setenv(KeychainNamespace.environmentVariable, "selftest", 1)
        // No namespace: identical to the release names.
        precondition(KeychainNamespace.names(namespace: nil) == release, "nil namespace keeps release names")
        precondition(KeychainNamespace.names(namespace: "") == release, "empty namespace keeps release names")

        // A namespace: every service differs from the release one, and they stay distinct.
        let dev = KeychainNamespace.names(namespace: "qa1")
        for (d, r) in zip(all(dev), all(release)) {
            precondition(d != r, "namespaced \(d) must differ from \(r)")
            precondition(d.hasPrefix(r), "namespaced name extends the release name")
        }
        precondition(Set(all(dev)).count == 4, "namespaced services are distinct")
        precondition(KeychainNamespace.names(namespace: "qa2") != dev, "different namespaces differ")

        // Resolution: explicit wins; otherwise a non-release bundle id; otherwise none.
        let rel = KeychainNamespace.releaseBundleIdentifier
        precondition(KeychainNamespace.resolveNamespace(explicit: "x", bundleIdentifier: rel) == "x")
        precondition(KeychainNamespace.resolveNamespace(explicit: "  ", bundleIdentifier: rel) == nil)
        precondition(KeychainNamespace.resolveNamespace(explicit: nil, bundleIdentifier: nil) == nil)
        precondition(KeychainNamespace.resolveNamespace(explicit: nil, bundleIdentifier: rel) == nil)
        precondition(
            KeychainNamespace.resolveNamespace(explicit: nil, bundleIdentifier: rel + ".dev") == rel + ".dev")

        // Plist beats env beats bundle id; release id compared case-insensitively.
        precondition(KeychainNamespace.resolveNamespace(infoPlist: "p", explicit: "e", bundleIdentifier: "b") == "p")
        precondition(KeychainNamespace.resolveNamespace(infoPlist: nil, explicit: "e", bundleIdentifier: "b") == "e")
        precondition(KeychainNamespace.resolveNamespace(explicit: nil, bundleIdentifier: "Com.Quasar.Photon") == nil)

        // Namespaced + release bundle id means the real defaults domain: legacy defaults bypassed.
        precondition(KeychainNamespace.sharesReleaseDefaults(namespace: "dev", bundleIdentifier: "Com.Quasar.Photon"))
        precondition(!KeychainNamespace.sharesReleaseDefaults(namespace: "dev", bundleIdentifier: rel + ".dev"))
        precondition(!KeychainNamespace.sharesReleaseDefaults(namespace: nil, bundleIdentifier: rel))

        // The live statics in Keychain resolve through activeNames, in both modes.
        precondition(Keychain.liveServiceNames == KeychainNamespace.activeNames, "Keychain statics use activeNames")

        #if PHOTON_DEV_TOOLS
        precondition(KeychainNamespace.active == "selftest", "dev build reads the env namespace")
        precondition(Keychain.liveServiceNames == KeychainNamespace.names(namespace: "selftest"))
        precondition(KeychainNamespace.activeNames == KeychainNamespace.names(namespace: "selftest"))
        precondition(KeychainNamespace.activeNames != release, "dev build never uses release names")
        #else
        precondition(KeychainNamespace.active == nil, "release build has no namespace whatever the env says")
        precondition(KeychainNamespace.activeNames == release, "release build keeps exact names")
        #endif
        print("KeychainNamespaceTests: all passed")
    }
}
