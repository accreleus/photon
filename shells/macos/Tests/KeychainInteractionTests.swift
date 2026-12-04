import Foundation
import Security

struct IsolatedBacking: SecItemBacking {
    let keychain: SecKeychain
    let real = SecurityFrameworkBacking()
    func scoped(_ q: [String: Any], add: Bool = false) -> [String: Any] {
        var result = q
        result[(add ? kSecUseKeychain : kSecMatchSearchList) as String] = add ? keychain : [keychain] as Any
        return result
    }
    func add(_ q: [String: Any]) -> OSStatus { real.add(scoped(q, add: true)) }
    func copyMatching(_ q: [String: Any]) -> (status: OSStatus, result: Any?) { real.copyMatching(scoped(q)) }
    func update(_ q: [String: Any], attributes: [String: Any]) -> OSStatus { real.update(scoped(q), attributes: attributes) }
    func delete(_ q: [String: Any]) -> OSStatus { real.delete(scoped(q)) }
}
@main enum KeychainInteractionTests {
    static func main() {
        let args = CommandLine.arguments
        var vault: SecKeychain?
        let path = args[2]
        let id = UUID(uuidString: "CC3A472C-7448-46BD-AE4A-C5299640BDDE")!
        if args[1] == "seed" {
            let password = "disposable-fixture-only"
            precondition(SecKeychainCreate(path, UInt32(password.utf8.count), password, false, nil, &vault) == errSecSuccess)
        } else {
            precondition(SecKeychainOpen(path, &vault) == errSecSuccess)
        }
        Keychain.backing = IsolatedBacking(keychain: vault!)
        if args[1] == "seed" {
            precondition(Keychain.saveToken(.init(accessToken: "synthetic-fixture", expiresAtUnixMs: nil), server: id) == nil)
            print("seeded disposable item")
        } else if args[1] == "cleanup" {
            precondition(SecKeychainDelete(vault!) == errSecSuccess)
        } else {
            let start = Date()
            var before: DarwinBoolean = false
            precondition(SecKeychainGetUserInteractionAllowed(&before) == errSecSuccess)
            let loaded = Keychain.loadToken(server: id)
            let authorized = args[1] == "authorized"
            precondition((loaded != nil) == authorized, "access must follow the item ACL")
            if authorized {
                precondition(Keychain.saveToken(.init(accessToken: "updated-fixture", expiresAtUnixMs: nil), server: id) == nil)
            }
            var after: DarwinBoolean = false
            precondition(SecKeychainGetUserInteractionAllowed(&after) == errSecSuccess)
            precondition(before.boolValue == after.boolValue, "restore the process interaction policy")
            precondition(Date().timeIntervalSince(start) < 2, "vault access must not wait for user input")
            print("PASS: authorized=\(authorized), prompt-free read, interaction policy restored")
        }
    }
}
