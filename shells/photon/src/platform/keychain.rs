//! Secure storage on Apple platforms: the Keychain as `core::storage`'s secret vault
//! ([`KeychainVault`]), for the macOS backend and for iOS and tvOS. `crate::storage` holds the
//! rest of the OS side of `core::storage` (the server list file, the preferences, the artwork
//! cache) and describes where the items go on each system.

use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::{CFString, CFStringRef};
use quasar_client_core::storage::{Accessibility, SecretVault, VaultError, VaultItem, VaultNaming};
use quasar_client_core::sync::Mutex;
use security_framework_sys::base::{errSecDuplicateItem, errSecItemNotFound, errSecSuccess};
use security_framework_sys::item::{
    kSecAttrAccount, kSecAttrLabel, kSecAttrService, kSecClass, kSecClassGenericPassword,
    kSecMatchLimit, kSecReturnData, kSecValueData,
};
#[cfg(target_os = "macos")]
use security_framework_sys::keychain::{
    SecKeychainGetUserInteractionAllowed, SecKeychainSetUserInteractionAllowed,
};
use security_framework_sys::keychain_item::{
    SecItemAdd, SecItemCopyMatching, SecItemDelete, SecItemUpdate,
};
use zeroize::Zeroizing;

extern "C" {
    // Security.framework constants `security-framework-sys` does not declare.
    static kSecAttrAccessible: CFStringRef;
    static kSecMatchLimitOne: CFStringRef;
    #[cfg(target_os = "macos")]
    static kSecUseDataProtectionKeychain: CFStringRef;
    static kSecAttrAccessibleWhenUnlockedThisDeviceOnly: CFStringRef;
    static kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly: CFStringRef;
}

/// `errSecMissingEntitlement`: the data-protection keychain refuses a binary without a keychain
/// access group.
pub const ERR_SEC_MISSING_ENTITLEMENT: i32 = -34018;

/// Serialises every Keychain call: the interaction switch is process-wide.
static KEYCHAIN: Mutex<()> = Mutex::new(());

/// Generic-password items in the login keychain, named by [`VaultNaming`].
#[derive(Debug, Clone, Copy)]
pub struct KeychainVault {
    naming: VaultNaming,
}

impl KeychainVault {
    pub fn new(naming: VaultNaming) -> Self {
        KeychainVault { naming }
    }

    pub fn naming(&self) -> VaultNaming {
        self.naming
    }

    fn key(&self, item: &VaultItem) -> (CFString, CFString) {
        (
            CFString::new(&self.naming.service(item)),
            CFString::new(&item.account()),
        )
    }

    /// The query that names one item: class, service, account.
    fn identity(&self, item: &VaultItem) -> Vec<(CFType, CFType)> {
        let (service, account) = self.key(item);
        vec![
            (
                key(unsafe { kSecClass }),
                key(unsafe { kSecClassGenericPassword }),
            ),
            (key(unsafe { kSecAttrService }), service.as_CFType()),
            (key(unsafe { kSecAttrAccount }), account.as_CFType()),
        ]
    }
}

impl KeychainVault {
    /// The `SecItemAdd` query for `item` holding `data`: identity, data, class, label.
    fn add_query(&self, item: &VaultItem, data: &CFData) -> CFDictionary<CFType, CFType> {
        let (service, _) = self.key(item);
        let mut add = self.identity(item);
        add.push((key(unsafe { kSecValueData }), data.as_CFType()));
        add.push((
            key(unsafe { kSecAttrAccessible }),
            accessibility(item.accessibility()),
        ));
        // What Keychain Access shows: the service names the app, the build and the kind.
        add.push((key(unsafe { kSecAttrLabel }), service.as_CFType()));
        dictionary(&add)
    }
}

fn key(constant: CFStringRef) -> CFType {
    // SAFETY: Security.framework's constants are valid CFStrings for the life of the process.
    unsafe { CFString::wrap_under_get_rule(constant) }.as_CFType()
}

fn accessibility(class: Accessibility) -> CFType {
    // SAFETY: as `key`.
    match class {
        Accessibility::WhenUnlockedThisDeviceOnly => {
            key(unsafe { kSecAttrAccessibleWhenUnlockedThisDeviceOnly })
        }
        Accessibility::AfterFirstUnlockThisDeviceOnly => {
            key(unsafe { kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly })
        }
    }
}

fn dictionary(pairs: &[(CFType, CFType)]) -> CFDictionary<CFType, CFType> {
    CFDictionary::from_CFType_pairs(pairs)
}

fn failure(operation: &str, status: i32) -> VaultError {
    let reason = match status {
        -25308 => {
            "user interaction is not allowed (the item needs a dialog, or the keychain is locked)"
        }
        -25293 => "authorisation failed",
        -128 => "the request was cancelled",
        ERR_SEC_MISSING_ENTITLEMENT => "this app has no keychain entitlement",
        -25244 => "another program owns this item, and this one may not delete it",
        _ => "unexpected status",
    };
    VaultError(format!("{operation}: {reason} (OSStatus {status})"))
}

/// Run `operation` with Keychain dialogs switched off, then restore the previous setting.
#[cfg(target_os = "macos")]
fn without_interaction<T>(
    operation: impl FnOnce() -> Result<T, VaultError>,
) -> Result<T, VaultError> {
    let _guard = KEYCHAIN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut previous: u8 = 0;
    // SAFETY: plain Security.framework calls with a valid out-pointer.
    let status = unsafe { SecKeychainGetUserInteractionAllowed(&mut previous) };
    if status != errSecSuccess {
        return Err(failure("read the interaction setting", status));
    }
    let status = unsafe { SecKeychainSetUserInteractionAllowed(0) };
    if status != errSecSuccess {
        return Err(failure("switch dialogs off", status));
    }
    let result = operation();
    unsafe { SecKeychainSetUserInteractionAllowed(previous) };
    result
}

/// iOS and tvOS: a generic password in the app's data-protection keychain never needs a dialog, so
/// there is nothing to switch off; calls are still serialised, as on macOS.
#[cfg(not(target_os = "macos"))]
fn without_interaction<T>(
    operation: impl FnOnce() -> Result<T, VaultError>,
) -> Result<T, VaultError> {
    let _guard = KEYCHAIN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    operation()
}

impl SecretVault for KeychainVault {
    fn get(&self, item: VaultItem) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
        let mut query = self.identity(&item);
        query.push((
            key(unsafe { kSecReturnData }),
            CFBoolean::true_value().as_CFType(),
        ));
        query.push((
            key(unsafe { kSecMatchLimit }),
            key(unsafe { kSecMatchLimitOne }),
        ));
        let query = dictionary(&query);
        without_interaction(|| {
            let mut result = std::ptr::null();
            // SAFETY: a valid query dictionary and out-pointer; the result is owned (create rule).
            let status = unsafe { SecItemCopyMatching(query.as_concrete_TypeRef(), &mut result) };
            if status == errSecItemNotFound {
                return Ok(None);
            }
            if status != errSecSuccess || result.is_null() {
                return Err(failure("read", status));
            }
            let data = unsafe { CFData::wrap_under_create_rule(result.cast()) };
            Ok(Some(Zeroizing::new(data.bytes().to_vec())))
        })
    }

    fn set(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
        let data = CFData::from_buffer(value);
        let class = accessibility(item.accessibility());
        let add = self.add_query(&item, &data);
        let identity = dictionary(&self.identity(&item));
        // The update re-asserts the class, as `Keychain.swift`'s `upsert` does.
        let changes = dictionary(&[
            (key(unsafe { kSecValueData }), data.as_CFType()),
            (key(unsafe { kSecAttrAccessible }), class),
        ]);
        without_interaction(|| {
            // SAFETY: valid dictionaries; no result requested.
            let status = unsafe { SecItemAdd(add.as_concrete_TypeRef(), std::ptr::null_mut()) };
            if status == errSecSuccess {
                return Ok(());
            }
            if status != errSecDuplicateItem {
                return Err(failure("store", status));
            }
            // Update in place rather than delete-then-add, which could lose the item.
            let status = unsafe {
                SecItemUpdate(
                    identity.as_concrete_TypeRef(),
                    changes.as_concrete_TypeRef(),
                )
            };
            if status == errSecSuccess {
                Ok(())
            } else {
                Err(failure("replace", status))
            }
        })
    }

    fn add(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
        let add = self.add_query(&item, &CFData::from_buffer(value));
        without_interaction(|| {
            // SAFETY: a valid dictionary; no result requested.
            let status = unsafe { SecItemAdd(add.as_concrete_TypeRef(), std::ptr::null_mut()) };
            // Already there: left as it is, which is the point.
            if status == errSecSuccess || status == errSecDuplicateItem {
                Ok(())
            } else {
                Err(failure("add", status))
            }
        })
    }

    fn delete(&self, item: VaultItem) -> Result<(), VaultError> {
        let identity = dictionary(&self.identity(&item));
        without_interaction(|| {
            // SAFETY: a valid query dictionary.
            let status = unsafe { SecItemDelete(identity.as_concrete_TypeRef()) };
            if status == errSecSuccess || status == errSecItemNotFound {
                Ok(())
            } else {
                Err(failure("delete", status))
            }
        })
    }
}

/// One `.dev` item `--forget-dev-keychain` found, and whether it was deleted.
#[cfg(debug_assertions)]
#[derive(Debug)]
pub struct Forgotten {
    pub service: String,
    pub account: String,
    pub outcome: Result<(), VaultError>,
}

/// Debug builds only (`--forget-dev-keychain`): delete every item of this app's `.dev` services
/// (the device key, and every server's token, saved password, pin and acknowledgement, whatever
/// the account). Never names a release service: the naming is fixed to
/// [`BuildFlavor::Development`] and every service is checked to end in `.dev` first. Each item
/// is listed (attributes only: no secret is read) and deleted on its own, with dialogs off, so an
/// item macOS will not let this program delete (`errSecInvalidOwnerEdit`, -25244: seen for items
/// another program created)
/// is reported and does not stop the rest. The `Err` beside the list is a service that could not
/// be listed.
#[cfg(debug_assertions)]
pub fn forget_dev_keychain() -> Vec<Result<Forgotten, (String, VaultError)>> {
    forget_dev_keychain_of(quasar_client_core::storage::PHOTON_APP_ID)
}

/// [`forget_dev_keychain`] for the app named `app_id`: a test names one of its own, so it neither
/// lists nor deletes what the development app has.
#[cfg(debug_assertions)]
pub fn forget_dev_keychain_of(
    app_id: &'static str,
) -> Vec<Result<Forgotten, (String, VaultError)>> {
    use quasar_client_core::storage::{BuildFlavor, ServerSecret};
    let naming = VaultNaming::new(app_id, BuildFlavor::Development);
    let any_server = uuid::Uuid::nil();
    let mut report = Vec::new();
    let kinds = std::iter::once(VaultItem::DeviceKey).chain(
        ServerSecret::ALL
            .into_iter()
            .map(|kind| VaultItem::Server(any_server, kind)),
    );
    for item in kinds {
        let service = naming.service(&item);
        if !service.ends_with(".dev") {
            report.push(Err((service, VaultError("not a .dev service".into()))));
            continue;
        }
        match dev_accounts(&service) {
            Err(error) => report.push(Err((service, error))),
            Ok(accounts) => {
                for account in accounts {
                    let outcome = delete_dev_item(&service, &account);
                    report.push(Ok(Forgotten {
                        service: service.clone(),
                        account,
                        outcome,
                    }));
                }
            }
        }
    }
    report
}

/// The accounts of every generic password of `service`. Reads attributes, never data.
#[cfg(debug_assertions)]
fn dev_accounts(service: &str) -> Result<Vec<String>, VaultError> {
    use core_foundation::array::CFArray;
    use security_framework_sys::item::{kSecMatchLimitAll, kSecReturnAttributes};
    let query = dictionary(&[
        (
            key(unsafe { kSecClass }),
            key(unsafe { kSecClassGenericPassword }),
        ),
        (
            key(unsafe { kSecAttrService }),
            CFString::new(service).as_CFType(),
        ),
        (
            key(unsafe { kSecReturnAttributes }),
            CFBoolean::true_value().as_CFType(),
        ),
        (
            key(unsafe { kSecMatchLimit }),
            key(unsafe { kSecMatchLimitAll }),
        ),
    ]);
    without_interaction(|| {
        let mut result = std::ptr::null();
        // SAFETY: a valid query and out-pointer; the result is owned (create rule).
        let status = unsafe { SecItemCopyMatching(query.as_concrete_TypeRef(), &mut result) };
        if status == errSecItemNotFound {
            return Ok(Vec::new());
        }
        if status != errSecSuccess || result.is_null() {
            return Err(failure("list", status));
        }
        // SAFETY: with `kSecMatchLimitAll` and attributes requested, an array of dictionaries.
        let items: CFArray<CFDictionary<CFString, CFType>> =
            unsafe { CFArray::wrap_under_create_rule(result.cast()) };
        let account_key = unsafe { CFString::wrap_under_get_rule(kSecAttrAccount) };
        Ok(items
            .iter()
            .filter_map(|attributes| {
                attributes
                    .find(&account_key)
                    .and_then(|value| value.downcast::<CFString>())
                    .map(|account| account.to_string())
            })
            .collect())
    })
}

/// Delete the one generic password named by `service` and `account`.
#[cfg(debug_assertions)]
fn delete_dev_item(service: &str, account: &str) -> Result<(), VaultError> {
    let query = dictionary(&[
        (
            key(unsafe { kSecClass }),
            key(unsafe { kSecClassGenericPassword }),
        ),
        (
            key(unsafe { kSecAttrService }),
            CFString::new(service).as_CFType(),
        ),
        (
            key(unsafe { kSecAttrAccount }),
            CFString::new(account).as_CFType(),
        ),
    ]);
    without_interaction(|| {
        // SAFETY: a valid query dictionary.
        let status = unsafe { SecItemDelete(query.as_concrete_TypeRef()) };
        if status == errSecSuccess || status == errSecItemNotFound {
            Ok(())
        } else {
            Err(failure("delete", status))
        }
    })
}

/// Try to add one item to the data-protection keychain and return the status. Used once, by
/// `tests/keychain.rs`, to record why this adapter uses the login keychain. An add that is
/// refused creates nothing; one that succeeds is deleted at once.
#[doc(hidden)]
#[cfg(target_os = "macos")]
pub fn data_protection_probe(naming: VaultNaming) -> i32 {
    let item = VaultItem::Server(
        uuid::Uuid::new_v4(),
        quasar_client_core::storage::ServerSecret::SessionToken,
    );
    let vault = KeychainVault::new(naming);
    let mut add = vault.identity(&item);
    add.push((
        key(unsafe { kSecUseDataProtectionKeychain }),
        CFBoolean::true_value().as_CFType(),
    ));
    add.push((
        key(unsafe { kSecValueData }),
        CFData::from_buffer(b"probe").as_CFType(),
    ));
    let add = dictionary(&add);
    let mut identity = vault.identity(&item);
    identity.push((
        key(unsafe { kSecUseDataProtectionKeychain }),
        CFBoolean::true_value().as_CFType(),
    ));
    let identity = dictionary(&identity);
    without_interaction(|| {
        let status = unsafe { SecItemAdd(add.as_concrete_TypeRef(), std::ptr::null_mut()) };
        if status == errSecSuccess {
            unsafe { SecItemDelete(identity.as_concrete_TypeRef()) };
        }
        Ok(status)
    })
    .unwrap_or(i32::MIN)
}

/// The platform layer's secure store on Apple platforms.
pub type SecureVault = KeychainVault;

/// This build's Keychain services.
pub fn secure_vault(naming: VaultNaming) -> SecureVault {
    KeychainVault::new(naming)
}
