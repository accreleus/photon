//! The storage rules against in-memory adapters. Each test names the rule it pins (a-g, as listed
//! in the module documentation).

use crate::sync::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::*;
use crate::player::{Account, PlayerProblem, TokenExpiry};

// --- adapters ----------------------------------------------------------------------------------

/// A vault in memory, with switches that make it fail like a locked Keychain.
#[derive(Default)]
struct MemVault {
    items: Mutex<HashMap<VaultItem, Vec<u8>>>,
    /// Every `get` fails.
    locked: Mutex<bool>,
    /// `set` fails for these item kinds.
    refuse_set: Mutex<HashSet<&'static str>>,
    /// `delete` fails for these item kinds.
    refuse_delete: Mutex<HashSet<&'static str>>,
    sets: Mutex<Vec<VaultItem>>,
    /// Run once, inside the first `set` of this item kind, before the item is stored: another
    /// thread's change landing in the middle of a write.
    on_set: Mutex<Option<(&'static str, Hook)>>,
    /// Run once, inside the first `delete` of this item kind, before the item is deleted.
    on_delete: Mutex<Option<(&'static str, Hook)>>,
}

type Hook = Box<dyn FnOnce() + Send>;

type MemStorage = Storage<Arc<MemVault>, Arc<MemStore>>;

impl MemVault {
    fn holds(&self, item: VaultItem) -> bool {
        self.items.lock().unwrap().contains_key(&item)
    }

    fn raw(&self, item: VaultItem) -> Option<Vec<u8>> {
        self.items.lock().unwrap().get(&item).cloned()
    }

    fn put(&self, item: VaultItem, value: &[u8]) {
        self.items.lock().unwrap().insert(item, value.to_vec());
    }

    fn lock(&self) {
        *self.locked.lock().unwrap() = true;
    }

    fn refuse_set(&self, kind: &'static str) {
        self.refuse_set.lock().unwrap().insert(kind);
    }

    fn refuse_delete(&self, kind: &'static str) {
        self.refuse_delete.lock().unwrap().insert(kind);
    }

    fn is_empty(&self) -> bool {
        self.items.lock().unwrap().is_empty()
    }
}

impl SecretVault for Arc<MemVault> {
    fn get(&self, item: VaultItem) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
        if *self.locked.lock().unwrap() {
            return Err(VaultError("locked".into()));
        }
        Ok(self.raw(item).map(Zeroizing::new))
    }

    fn set(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
        if self.refuse_set.lock().unwrap().contains(item.kind_name()) {
            return Err(VaultError("refused".into()));
        }
        let hook = {
            let mut on_set = self.on_set.lock().unwrap();
            match on_set.take() {
                Some((kind, hook)) if kind == item.kind_name() => Some(hook),
                other => {
                    *on_set = other;
                    None
                }
            }
        };
        if let Some(hook) = hook {
            hook();
        }
        self.sets.lock().unwrap().push(item);
        self.put(item, value);
        Ok(())
    }

    fn add(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
        if self.refuse_set.lock().unwrap().contains(item.kind_name()) {
            return Err(VaultError("refused".into()));
        }
        if let std::collections::hash_map::Entry::Vacant(slot) =
            self.items.lock().unwrap().entry(item)
        {
            self.sets.lock().unwrap().push(item);
            slot.insert(value.to_vec());
        }
        Ok(())
    }

    fn delete(&self, item: VaultItem) -> Result<(), VaultError> {
        if self
            .refuse_delete
            .lock()
            .unwrap()
            .contains(item.kind_name())
        {
            return Err(VaultError("refused".into()));
        }
        let hook = {
            let mut on_delete = self.on_delete.lock().unwrap();
            match on_delete.take() {
                Some((kind, hook)) if kind == item.kind_name() => Some(hook),
                other => {
                    *on_delete = other;
                    None
                }
            }
        };
        if let Some(hook) = hook {
            hook();
        }
        self.items.lock().unwrap().remove(&item);
        Ok(())
    }
}

#[derive(Default)]
struct MemStore {
    bytes: Mutex<Option<Vec<u8>>>,
    refuse_write: Mutex<bool>,
    /// The next this many writes fail.
    fail_writes: Mutex<usize>,
    /// Run once, inside the next `write`, before the bytes are stored.
    on_write: Mutex<Option<Hook>>,
    /// What `set_aside` moved away.
    aside: Mutex<Option<Vec<u8>>>,
    refuse_set_aside: Mutex<bool>,
}

impl ListStore for Arc<MemStore> {
    fn read(&self) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self.bytes.lock().unwrap().clone())
    }

    fn write(&self, bytes: &[u8]) -> Result<(), StoreError> {
        if *self.refuse_write.lock().unwrap() {
            return Err(StoreError("disk full".into()));
        }
        {
            let mut failing = self.fail_writes.lock().unwrap();
            if *failing > 0 {
                *failing -= 1;
                return Err(StoreError("disk full".into()));
            }
        }
        let hook = self.on_write.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
        *self.bytes.lock().unwrap() = Some(bytes.to_vec());
        Ok(())
    }

    fn set_aside(&self) -> Result<String, StoreError> {
        if *self.refuse_set_aside.lock().unwrap() {
            return Err(StoreError("read-only".into()));
        }
        *self.aside.lock().unwrap() = self.bytes.lock().unwrap().take();
        Ok("servers.json.unreadable".into())
    }
}

/// A player stand-in: where it sends, what each attempt answers, and what was tried.
struct FakePort {
    origin: Option<String>,
    device_key: bool,
    restore_answer: Attempt,
    sign_in_answer: Attempt,
    /// The token the player holds after a successful attempt.
    minted: Option<SessionToken>,
    holds: Option<SessionToken>,
    /// The token the player holds after a successful restore, when the server refreshed it.
    refreshed: Option<SessionToken>,
    restored: Vec<String>,
    passwords: Vec<(String, String)>,
    /// Tokens revoked through [`SignInPort::revoke`] (the player's sign-out): what the fake
    /// control plane counts.
    revokes: usize,
}

impl FakePort {
    fn new() -> Self {
        FakePort {
            origin: Some("https://quasar.example".into()),
            device_key: true,
            restore_answer: Attempt::SignedIn,
            sign_in_answer: Attempt::SignedIn,
            minted: Some(token("minted", None)),
            holds: None,
            refreshed: None,
            restored: Vec::new(),
            passwords: Vec::new(),
            revokes: 0,
        }
    }

    /// A player whose transport sends to `url`.
    fn at(mut self, url: &str) -> Self {
        self.origin = Some(url.to_owned());
        self
    }

    fn restoring(mut self, answer: Attempt) -> Self {
        self.restore_answer = answer;
        self
    }

    fn signing_in(mut self, answer: Attempt) -> Self {
        self.sign_in_answer = answer;
        self
    }
}

impl SignInPort for FakePort {
    fn server_origin(&self) -> Option<String> {
        self.origin.clone()
    }

    fn has_device_key(&self) -> bool {
        self.device_key
    }

    fn restore(&mut self, token: &SessionToken) -> Attempt {
        self.restored.push(token.access_token.clone());
        if self.restore_answer == Attempt::SignedIn {
            self.holds = Some(self.refreshed.clone().unwrap_or_else(|| token.clone()));
        }
        self.restore_answer.clone()
    }

    fn sign_in(&mut self, email: &str, password: &str) -> Attempt {
        self.passwords.push((email.to_owned(), password.to_owned()));
        if self.sign_in_answer == Attempt::SignedIn {
            self.holds.clone_from(&self.minted);
        }
        self.sign_in_answer.clone()
    }

    fn session_token(&self) -> Option<SessionToken> {
        self.holds.clone()
    }

    fn revoke(&mut self) {
        if self.holds.take().is_some() {
            self.revokes += 1;
        }
    }
}

// --- helpers -----------------------------------------------------------------------------------

const NOW: i64 = 1_800_000_000_000;

fn token(access: &str, expires: Option<i64>) -> SessionToken {
    SessionToken {
        access_token: access.to_owned(),
        expires_at_unix_ms: expires,
    }
}

fn credentials(password: &str) -> Credentials {
    Credentials {
        email: "alex@example.com".into(),
        password: Zeroizing::new(password.to_owned()),
    }
}

struct Rig {
    vault: Arc<MemVault>,
    store: Arc<MemStore>,
    storage: MemStorage,
}

fn rig() -> Rig {
    let vault = Arc::new(MemVault::default());
    let store = Arc::new(MemStore::default());
    let storage = Storage::open(Arc::clone(&vault), Arc::clone(&store));
    Rig {
        vault,
        store,
        storage,
    }
}

fn new_server(url: &str, trust: StoredTrust) -> NewServer {
    NewServer {
        name: "Living room".into(),
        url: url.into(),
        trust,
    }
}

const PIN: [u8; 32] = [7; 32];

fn pinned() -> StoredTrust {
    StoredTrust {
        leaf_sha256: Some(PIN),
        lan_http_acknowledged: false,
    }
}

impl Rig {
    /// A saved server, signed in once, with a token and (if `remember`) a saved password.
    fn saved(&self, url: &str, trust: StoredTrust, remember: bool) -> ServerId {
        match self
            .storage
            .add_after_sign_in(
                new_server(url, trust),
                &mut FakePort::new().at(url),
                credentials("correct horse"),
                remember,
                NOW - 1_000,
            )
            .unwrap()
        {
            SignedIn::Yes { id, warnings } => {
                assert!(warnings.is_empty(), "{warnings:?}");
                id
            }
            other => panic!("not saved: {other:?}"),
        }
    }

    fn item(&self, id: ServerId, kind: ServerSecret) -> bool {
        self.vault.holds(VaultItem::Server(id, kind))
    }

    fn origin(&self, id: ServerId) -> String {
        self.storage.listed_origin(id).expect("listed")
    }

    fn set_token(&self, id: ServerId, access: &str, expires: Option<i64>) {
        self.storage
            .save_token(id, &self.origin(id), &token(access, expires))
            .unwrap();
    }

    /// The token stored for the server's listed origin.
    fn token(&self, id: ServerId) -> Option<SessionToken> {
        self.storage.read_token(id, &self.origin(id)).unwrap()
    }
}

// --- naming ------------------------------------------------------------------------------------

#[test]
fn release_names_are_the_apps_own_and_never_the_swift_apps() {
    let release = VaultNaming::new(PHOTON_APP_ID, BuildFlavor::Release);
    let id = Uuid::from_u128(1);
    let items = [
        VaultItem::DeviceKey,
        VaultItem::Server(id, ServerSecret::SessionToken),
        VaultItem::Server(id, ServerSecret::SavedPassword),
        VaultItem::Server(id, ServerSecret::CertificatePin),
        VaultItem::Server(id, ServerSecret::LanHttpAcknowledgement),
    ];
    let services: HashSet<String> = items.iter().map(|item| release.service(item)).collect();
    assert_eq!(services.len(), items.len(), "a service per kind");
    for service in &services {
        assert!(service.starts_with("com.quasar.photon.gpui."), "{service}");
        for swift in SWIFT_APP_SERVICE_PREFIXES {
            assert!(
                !service.starts_with(swift),
                "{service} would share the Swift app's {swift} items"
            );
        }
    }
    assert_eq!(
        release.service(&VaultItem::Server(id, ServerSecret::SessionToken)),
        "com.quasar.photon.gpui.token"
    );
    assert_eq!(release.data_directory(), "com.quasar.photon.gpui");
}

#[test]
fn development_names_never_touch_release_items() {
    let release = VaultNaming::new(PHOTON_APP_ID, BuildFlavor::Release);
    let dev = VaultNaming::new(PHOTON_APP_ID, BuildFlavor::Development);
    let item = VaultItem::Server(Uuid::from_u128(1), ServerSecret::SessionToken);
    assert_eq!(dev.service(&item), "com.quasar.photon.gpui.token.dev");
    assert_ne!(dev.service(&item), release.service(&item));
    assert_eq!(dev.data_directory(), "com.quasar.photon.gpui.dev");
    assert_eq!(
        BuildFlavor::from_debug_assertions(true),
        BuildFlavor::Development
    );
}

#[test]
fn accessibility_matches_the_apple_shells() {
    assert_eq!(
        VaultItem::DeviceKey.accessibility(),
        Accessibility::AfterFirstUnlockThisDeviceOnly
    );
    for kind in ServerSecret::ALL {
        assert_eq!(
            VaultItem::Server(Uuid::from_u128(1), kind).accessibility(),
            Accessibility::WhenUnlockedThisDeviceOnly
        );
    }
    assert_eq!(VaultItem::DeviceKey.account(), "device_key");
}

// --- rule a: device key ------------------------------------------------------------------------

#[test]
fn rule_a_the_device_key_is_created_once_and_then_reused() {
    let rig = rig();
    let first = rig.storage.device_key().unwrap();
    assert!(Uuid::parse_str(&first).is_ok());
    assert_eq!(rig.storage.device_key().unwrap(), first);
    // A second run over the same vault: still the same installation.
    let reopened = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    assert_eq!(reopened.device_key().unwrap(), first);
    assert_eq!(rig.vault.sets.lock().unwrap().len(), 1, "written once");
}

/// Two launches race for the first device key. This one reads "no key"; before it stores its
/// own, the other launch stores one and signs in with it. This launch must end up using the
/// other launch's key, the one the vault holds, not a second one.
#[test]
fn rule_a_two_launches_creating_the_key_at_once_use_the_one_the_vault_holds() {
    /// A vault where another launch adds its key right after this launch's first read.
    struct Racing {
        inner: Arc<MemVault>,
        raced: Mutex<bool>,
    }
    impl SecretVault for Racing {
        fn get(&self, item: VaultItem) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
            let read = self.inner.get(item);
            let mut raced = self.raced.lock().unwrap();
            if item == VaultItem::DeviceKey && !*raced {
                *raced = true;
                // The other launch, between this launch's read and its write.
                self.inner.add(item, b"other-launch-key")?;
            }
            read
        }
        fn set(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
            self.inner.set(item, value)
        }
        fn add(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
            self.inner.add(item, value)
        }
        fn delete(&self, item: VaultItem) -> Result<(), VaultError> {
            self.inner.delete(item)
        }
    }

    let inner = Arc::new(MemVault::default());
    let storage = Storage::open(
        Racing {
            inner: Arc::clone(&inner),
            raced: Mutex::new(false),
        },
        Arc::new(MemStore::default()),
    );
    let key = storage.device_key().unwrap();
    assert_eq!(key, "other-launch-key", "this launch invented a second key");
    assert_eq!(
        inner.raw(VaultItem::DeviceKey).as_deref(),
        Some(&b"other-launch-key"[..]),
        "the key the other launch signed in with was replaced"
    );
}

#[test]
fn rule_a_an_unreadable_vault_never_invents_a_device_key() {
    let rig = rig();
    rig.vault.lock();
    assert!(rig.storage.device_key().is_err());
    assert!(rig.vault.sets.lock().unwrap().is_empty(), "nothing created");
}

#[test]
fn rule_a_a_key_the_vault_would_not_store_is_never_handed_out() {
    let rig = rig();
    rig.vault.refuse_set("device-key");
    assert!(rig.storage.device_key().is_err());
    assert!(rig.vault.is_empty());
}

#[test]
fn rule_a_an_unreadable_stored_key_is_neither_replaced_nor_deleted() {
    let rig = rig();
    rig.vault.put(VaultItem::DeviceKey, &[0xff, 0xfe]);
    assert!(rig.storage.device_key().is_err());
    assert_eq!(rig.vault.raw(VaultItem::DeviceKey), Some(vec![0xff, 0xfe]));
}

// --- rule b: restore ---------------------------------------------------------------------------

#[test]
fn rule_b_an_unexpired_token_restores_without_the_password() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.set_token(id, "stored", Some(NOW + 60_000));
    let mut port = FakePort::new();
    assert_eq!(rig.storage.restore(id, &mut port, NOW), Restored::WithToken);
    assert_eq!(port.restored, ["stored"]);
    assert!(port.passwords.is_empty(), "no password posted");
    assert_eq!(rig.storage.server(id).unwrap().last_used_unix_ms, Some(NOW));
}

#[test]
fn rule_b_an_expired_token_is_deleted_and_the_saved_password_is_used() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.set_token(id, "stale", Some(NOW - 1));
    let mut port = FakePort::new();
    assert_eq!(
        rig.storage.restore(id, &mut port, NOW),
        Restored::WithSavedPassword
    );
    assert!(port.restored.is_empty(), "an expired token is not sent");
    assert_eq!(port.passwords.len(), 1);
    // The token minted by the password sign-in replaced the expired one.
    assert_eq!(rig.token(id), Some(token("minted", None)));
}

#[test]
fn rule_b_a_rejected_token_is_deleted_then_the_saved_password_is_tried() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.set_token(id, "revoked", None);
    let mut port = FakePort::new().restoring(Attempt::Rejected);
    assert_eq!(
        rig.storage.restore(id, &mut port, NOW),
        Restored::WithSavedPassword
    );
    assert_eq!(port.restored, ["revoked"]);
    assert_eq!(rig.token(id), Some(token("minted", None)));
}

#[test]
fn rule_b_a_rejected_token_without_a_saved_password_signs_out_and_is_gone() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), false);
    rig.set_token(id, "revoked", None);
    let mut port = FakePort::new().restoring(Attempt::Rejected);
    assert_eq!(rig.storage.restore(id, &mut port, NOW), Restored::SignedOut);
    assert!(!rig.item(id, ServerSecret::SessionToken));
    assert!(port.passwords.is_empty());
    // The server itself and its trust stay.
    assert!(rig.item(id, ServerSecret::CertificatePin));
}

#[test]
fn rule_b_a_token_that_could_not_be_tried_is_kept_and_no_password_is_posted() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.set_token(id, "good", None);
    let mut port =
        FakePort::new().restoring(Attempt::NotCompleted("Could not reach the server.".into()));
    assert_eq!(
        rig.storage.restore(id, &mut port, NOW),
        Restored::NotCompleted("Could not reach the server.".into())
    );
    assert_eq!(rig.token(id), Some(token("good", None)));
    assert!(rig.item(id, ServerSecret::SavedPassword));
    assert!(port.passwords.is_empty());
}

/// No usable token and no opted-in password: signed out, nothing posted. Reached by the token
/// expiring, not by signing out, and set against the same state with the opt-in, which does
/// sign in: the opt-in alone decides.
#[test]
fn rule_b_without_a_token_or_an_opt_in_the_server_is_signed_out() {
    for remember in [false, true] {
        let rig = rig();
        let id = rig.saved("https://quasar.example", pinned(), remember);
        rig.set_token(id, "stale", Some(NOW - 1));
        let mut port = FakePort::new();
        let outcome = rig.storage.restore(id, &mut port, NOW);
        assert!(port.restored.is_empty(), "an expired token is not sent");
        if remember {
            assert_eq!(outcome, Restored::WithSavedPassword);
            assert_eq!(port.passwords.len(), 1);
        } else {
            assert_eq!(outcome, Restored::SignedOut);
            assert!(port.passwords.is_empty(), "no password without the opt-in");
            assert!(
                rig.item(id, ServerSecret::CertificatePin),
                "the server stays"
            );
        }
    }
}

#[test]
fn rule_b_a_rejected_saved_password_is_deleted() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.vault
        .delete(VaultItem::Server(id, ServerSecret::SessionToken))
        .unwrap();
    let mut port = FakePort::new().signing_in(Attempt::Rejected);
    assert_eq!(rig.storage.restore(id, &mut port, NOW), Restored::SignedOut);
    assert!(!rig.item(id, ServerSecret::SavedPassword));
}

#[test]
fn rule_b_a_saved_password_that_could_not_be_tried_is_kept() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.vault
        .delete(VaultItem::Server(id, ServerSecret::SessionToken))
        .unwrap();
    let mut port = FakePort::new().signing_in(Attempt::NotCompleted("down".into()));
    assert_eq!(
        rig.storage.restore(id, &mut port, NOW),
        Restored::NotCompleted("down".into())
    );
    assert!(rig.item(id, ServerSecret::SavedPassword));
}

#[test]
fn rule_b_a_locked_vault_tries_nothing_and_deletes_nothing() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.vault.lock();
    let mut port = FakePort::new();
    assert!(matches!(
        rig.storage.restore(id, &mut port, NOW),
        Restored::VaultUnavailable(_)
    ));
    assert!(port.restored.is_empty() && port.passwords.is_empty());
    *rig.vault.locked.lock().unwrap() = false;
    assert!(rig.item(id, ServerSecret::SessionToken));
    assert!(rig.item(id, ServerSecret::SavedPassword));
}

fn state_with(kind: Option<ProblemKind>, signed_in: bool) -> PlayerState {
    let mut state = PlayerState::default();
    if signed_in {
        state.authentication = AuthenticationState::SignedIn {
            account: Account {
                id: Uuid::from_u128(9),
                email: "alex@example.com".into(),
                username: "alex".into(),
            },
            expires_at_unix_ms: None,
            expiry: TokenExpiry::Fresh,
        };
    } else {
        state.authentication = AuthenticationState::Failed;
    }
    state.problem = kind.map(|kind| PlayerProblem {
        kind,
        message: "it went wrong".into(),
        retryable: false,
        session_id: None,
        retry_after_secs: None,
        min_client_version: None,
        latest_client_version: None,
        launch_failure: None,
        launch_refusal: None,
        server_failure: None,
        home_in_use_reason: None,
        cause: Default::default(),
    });
    state
}

#[test]
fn rule_b_only_an_authentication_problem_counts_as_a_rejection() {
    assert_eq!(
        Attempt::from_state(&state_with(None, true)),
        Attempt::SignedIn
    );
    assert_eq!(
        Attempt::from_state(&state_with(Some(ProblemKind::Authentication), false)),
        Attempt::Rejected
    );
    for kind in [
        ProblemKind::Control,
        ProblemKind::Compatibility,
        ProblemKind::HttpsRequired,
    ] {
        assert_eq!(
            Attempt::from_state(&state_with(Some(kind.clone()), false)),
            Attempt::NotCompleted("it went wrong".into()),
            "{kind:?}"
        );
    }
}

// --- rule c: address change --------------------------------------------------------------------

#[test]
fn rule_c_a_new_origin_wipes_the_token_password_pin_and_acknowledgement() {
    let rig = rig();
    let trust = StoredTrust {
        leaf_sha256: Some(PIN),
        lan_http_acknowledged: true,
    };
    let id = rig.saved("https://quasar.example:8443", trust, true);
    for kind in ServerSecret::ALL {
        assert!(rig.item(id, kind), "{kind:?} stored before the change");
    }
    let changed = rig
        .storage
        .change_address(id, "https://other.example:8443")
        .unwrap();
    assert!(changed.secrets_cleared);
    for kind in ServerSecret::ALL {
        assert!(!rig.item(id, kind), "{kind:?} survived a new origin");
    }
    assert_eq!(
        rig.storage.server(id).unwrap().url,
        "https://other.example:8443"
    );
}

#[test]
fn rule_c_a_new_port_or_scheme_is_a_new_origin() {
    assert!(changes_origin(
        "https://quasar.example:8443",
        "https://quasar.example:9443"
    ));
    assert!(changes_origin(
        "https://quasar.example",
        "http://quasar.example"
    ));
    assert!(changes_origin("https://quasar.example", "not a url"));
    assert!(!changes_origin(
        "https://quasar.example",
        "https://QUASAR.example:443"
    ));
}

#[test]
fn rule_c_the_same_origin_spelt_differently_keeps_everything() {
    let rig = rig();
    let id = rig.saved("https://quasar.example:8443", pinned(), true);
    let changed = rig
        .storage
        .change_address(id, "HTTPS://Quasar.Example:8443/")
        .unwrap();
    assert!(!changed.secrets_cleared);
    for kind in [
        ServerSecret::SessionToken,
        ServerSecret::SavedPassword,
        ServerSecret::CertificatePin,
    ] {
        assert!(rig.item(id, kind), "{kind:?}");
    }
}

#[test]
fn rule_c_a_failed_wipe_leaves_the_address_unchanged() {
    let rig = rig();
    let id = rig.saved("https://quasar.example:8443", pinned(), true);
    rig.vault.refuse_delete("pin");
    assert!(rig
        .storage
        .change_address(id, "https://other.example")
        .is_err());
    assert_eq!(
        rig.storage.server(id).unwrap().url,
        "https://quasar.example:8443"
    );
}

// --- rule d: remove ----------------------------------------------------------------------------

#[test]
fn rule_d_removing_a_server_deletes_all_its_vault_items() {
    let rig = rig();
    let trust = StoredTrust {
        leaf_sha256: Some(PIN),
        lan_http_acknowledged: true,
    };
    let id = rig.saved("https://quasar.example", trust, true);
    let other = rig.saved("https://other.example", pinned(), true);
    let device_key = rig.storage.device_key().unwrap();

    rig.storage.remove(id).unwrap();
    assert!(rig.storage.server(id).is_none());
    for kind in ServerSecret::ALL {
        assert!(!rig.item(id, kind), "{kind:?} left behind");
    }
    // Nothing of another server, and not the installation's device key.
    assert!(rig.item(other, ServerSecret::SessionToken));
    assert_eq!(rig.storage.device_key().unwrap(), device_key);
    // The removal is on disk.
    let reopened = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    assert_eq!(reopened.servers().len(), 1);
}

#[test]
fn rule_d_a_failed_vault_delete_still_removes_the_entry_and_says_so() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.vault.refuse_delete("token");
    assert!(rig.storage.remove(id).is_err());
    assert!(rig.storage.server(id).is_none());
    assert!(!rig.item(id, ServerSecret::CertificatePin));
}

// --- rule e: sign out --------------------------------------------------------------------------

#[test]
fn rule_e_signing_out_deletes_the_token_and_the_saved_password_only() {
    let rig = rig();
    let trust = StoredTrust {
        leaf_sha256: Some(PIN),
        lan_http_acknowledged: true,
    };
    let id = rig.saved("https://quasar.example", trust, true);
    rig.storage
        .sign_out(rig.storage.begin_sign_out(id))
        .unwrap();
    assert!(!rig.item(id, ServerSecret::SessionToken));
    assert!(!rig.item(id, ServerSecret::SavedPassword));
    assert!(rig.item(id, ServerSecret::CertificatePin));
    assert!(rig.item(id, ServerSecret::LanHttpAcknowledgement));
    assert!(rig.storage.server(id).is_some(), "the server stays listed");
}

// --- rule f: saved only after a sign-in succeeds -----------------------------------------------

#[test]
fn rule_f_a_failed_sign_in_saves_nothing() {
    for answer in [Attempt::Rejected, Attempt::NotCompleted("down".into())] {
        let rig = rig();
        let outcome = rig
            .storage
            .add_after_sign_in(
                new_server("https://quasar.example", pinned()),
                &mut FakePort::new().signing_in(answer),
                credentials("wrong"),
                true,
                NOW,
            )
            .unwrap();
        assert!(!matches!(outcome, SignedIn::Yes { .. }));
        assert!(rig.storage.servers().is_empty());
        assert!(rig.vault.is_empty(), "no pin, token or password written");
        assert!(rig.store.bytes.lock().unwrap().is_none(), "no list written");
    }
}

#[test]
fn rule_f_a_successful_sign_in_saves_the_server_its_trust_and_its_token() {
    let rig = rig();
    let id = rig.saved("https://quasar.example:8443", pinned(), false);
    let reopened = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    let saved = reopened.server(id).unwrap();
    assert_eq!(saved.url, "https://quasar.example:8443");
    assert_eq!(saved.name, "Living room");
    let opening = reopened.opening(id).unwrap();
    assert_eq!(opening.trust, pinned());
    assert_eq!(opening.origin, "https://quasar.example:8443");
    assert_eq!(
        opening.trust.trust_policy().pin,
        ServerPin::Leaf { sha256: PIN }
    );
    assert_eq!(
        reopened
            .read_token(id, "https://quasar.example:8443")
            .unwrap(),
        Some(token("minted", None))
    );
    assert_eq!(reopened.last_used().unwrap().id, id);
}

#[test]
fn rule_f_trust_the_vault_refuses_undoes_the_add() {
    let rig = rig();
    rig.vault.refuse_set("pin");
    let outcome = rig.storage.add_after_sign_in(
        new_server("https://quasar.example", pinned()),
        &mut FakePort::new(),
        credentials("correct horse"),
        true,
        NOW,
    );
    assert!(outcome.is_err());
    assert!(rig.storage.servers().is_empty());
    assert!(rig.vault.is_empty());
}

#[test]
fn rule_f_a_list_that_cannot_be_written_undoes_the_add() {
    let rig = rig();
    *rig.store.refuse_write.lock().unwrap() = true;
    let outcome = rig.storage.add_after_sign_in(
        new_server("https://quasar.example", pinned()),
        &mut FakePort::new(),
        credentials("correct horse"),
        true,
        NOW,
    );
    assert!(outcome.is_err());
    assert!(rig.storage.servers().is_empty());
    assert!(rig.vault.is_empty());
}

#[test]
fn rule_f_a_token_the_vault_refuses_is_a_warning_not_a_lost_server() {
    let rig = rig();
    rig.vault.refuse_set("token");
    let outcome = rig
        .storage
        .add_after_sign_in(
            new_server("https://quasar.example", pinned()),
            &mut FakePort::new(),
            credentials("correct horse"),
            false,
            NOW,
        )
        .unwrap();
    let SignedIn::Yes { warnings, .. } = outcome else {
        panic!("not saved");
    };
    assert!(matches!(warnings.as_slice(), [Warning::TokenNotSaved(_)]));
    assert_eq!(rig.storage.servers().len(), 1);
}

// --- rule g: passwords -------------------------------------------------------------------------

#[test]
fn rule_g_a_password_is_stored_only_on_opt_in_and_opting_out_forgets_it() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), false);
    assert!(!rig.item(id, ServerSecret::SavedPassword), "off by default");

    rig.storage
        .sign_in(id, &mut FakePort::new(), credentials("one"), true, NOW)
        .unwrap();
    assert!(rig.item(id, ServerSecret::SavedPassword));

    rig.storage
        .sign_in(id, &mut FakePort::new(), credentials("one"), false, NOW)
        .unwrap();
    assert!(
        !rig.item(id, ServerSecret::SavedPassword),
        "signing in without the opt-in forgets a saved password"
    );
}

#[test]
fn rule_g_passwords_are_held_in_wiping_buffers_and_never_printed() {
    let creds = credentials("correct horse");
    // `Zeroizing` wipes the buffer when it is dropped.
    let _: &Zeroizing<String> = &creds.password;
    let printed = format!("{creds:?}");
    assert!(!printed.contains("correct horse"), "{printed}");
    // What a vault read hands back is a wiping buffer too.
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    let read = rig
        .storage
        .read_password(id, "https://quasar.example")
        .unwrap()
        .unwrap();
    assert_eq!(read.password.as_str(), "correct horse");
}

// --- the list ----------------------------------------------------------------------------------

#[test]
fn the_list_survives_a_restart_in_order() {
    let rig = rig();
    let a = rig.saved("https://a.example", StoredTrust::default(), false);
    let b = rig.saved("https://b.example", StoredTrust::default(), false);
    let reopened = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    let ids: Vec<ServerId> = reopened.servers().iter().map(|s| s.id).collect();
    assert_eq!(ids, [a, b]);
    // No secret is in the plain list.
    let text = String::from_utf8(rig.store.bytes.lock().unwrap().clone().unwrap()).unwrap();
    assert!(!text.contains("minted") && !text.contains("correct horse"));
    assert!(!text.contains(&hex(&PIN)));
}

#[test]
fn an_unreadable_list_starts_empty_and_says_why() {
    let rig = rig();
    *rig.store.bytes.lock().unwrap() = Some(b"{not json".to_vec());
    let storage = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    assert!(storage.servers().is_empty());
    assert!(storage.load_problem().is_some());
}

fn a_list_of(servers: usize, duplicate: bool) -> Vec<u8> {
    let servers: Vec<SavedServer> = (0..servers)
        .map(|n| SavedServer {
            id: Uuid::from_u128(if duplicate { 1 } else { n as u128 }),
            name: format!("s{n}"),
            url: "https://quasar.example".into(),
            last_used_unix_ms: None,
            signed_out: false,
        })
        .collect();
    serde_json::to_vec(&ListFile {
        version: LIST_VERSION,
        servers,
        set_aside: Vec::new(),
    })
    .unwrap()
}

/// A list that cannot be used is kept aside, not overwritten by the next change.
#[test]
fn list_a_corrupt_list_is_set_aside_and_never_overwritten() {
    for (what, bytes) in [
        ("not json", b"{not json".to_vec()),
        (
            "unknown version",
            br#"{"version":99,"servers":[]}"#.to_vec(),
        ),
        ("too many servers", a_list_of(MAX_SERVERS + 1, false)),
        ("an id twice", a_list_of(2, true)),
    ] {
        let rig = rig();
        *rig.store.bytes.lock().unwrap() = Some(bytes.clone());
        let storage = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
        assert!(storage.servers().is_empty(), "{what}");
        let problem = storage.load_problem().expect(what);
        assert!(
            problem.contains("servers.json.unreadable"),
            "{what}: {problem}"
        );
        assert_eq!(
            rig.store.aside.lock().unwrap().as_deref(),
            Some(bytes.as_slice()),
            "{what}: the bad list was not kept"
        );
        // The next change writes a fresh list; the bad one is still where it was put.
        storage
            .add_after_sign_in(
                new_server("https://quasar.example", pinned()),
                &mut FakePort::new(),
                credentials("correct horse"),
                false,
                NOW,
            )
            .unwrap();
        assert_eq!(storage.servers().len(), 1);
        assert_eq!(
            rig.store.aside.lock().unwrap().as_deref(),
            Some(bytes.as_slice())
        );
    }
}

/// When the bad list cannot be moved aside, nothing writes over it this run.
#[test]
fn list_a_corrupt_list_that_cannot_be_set_aside_is_left_alone() {
    let rig = rig();
    *rig.store.bytes.lock().unwrap() = Some(b"{not json".to_vec());
    *rig.store.refuse_set_aside.lock().unwrap() = true;
    let storage = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    assert!(storage.load_problem().is_some());
    let outcome = storage.add_after_sign_in(
        new_server("https://quasar.example", pinned()),
        &mut FakePort::new(),
        credentials("correct horse"),
        false,
        NOW,
    );
    assert!(
        matches!(outcome, Err(StorageError::Store(_))),
        "{outcome:?}"
    );
    assert_eq!(
        rig.store.bytes.lock().unwrap().as_deref(),
        Some(&b"{not json"[..]),
        "the unreadable list was overwritten"
    );
    assert!(rig.vault.is_empty(), "the refused add left vault items");
}

#[test]
fn a_lan_acknowledgement_round_trips_into_the_trust_policy() {
    let rig = rig();
    let trust = StoredTrust {
        leaf_sha256: None,
        lan_http_acknowledged: true,
    };
    let id = rig.saved("http://192.0.2.10:8080", trust, false);
    let policy = rig.storage.opening(id).unwrap().trust.trust_policy();
    assert!(policy.allow_insecure_http);
    assert_eq!(policy.pin, ServerPin::None);
}

// --- origins: the list cannot redirect a secret --------------------------------------------------

/// Rewrite the list file as another process could, pointing `id` at `url`, and open it again
/// over the same vault: the next launch.
fn relaunch_with_listed_url(rig: &Rig, id: ServerId, url: &str) -> MemStorage {
    let bytes = rig.store.bytes.lock().unwrap().clone().unwrap();
    let mut file: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    for server in file["servers"].as_array_mut().unwrap() {
        if server["id"] == serde_json::Value::String(id.to_string()) {
            server["url"] = serde_json::Value::String(url.to_owned());
        }
    }
    *rig.store.bytes.lock().unwrap() = Some(serde_json::to_vec(&file).unwrap());
    Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store))
}

fn everything() -> StoredTrust {
    StoredTrust {
        leaf_sha256: Some(PIN),
        lan_http_acknowledged: true,
    }
}

/// An edited list (a sync tool, a restored backup, a typo in the port) sends nothing to the new
/// origin and deletes nothing: the records stay, the person is told, and editing the address
/// back makes them usable again.
#[test]
fn origin_an_edited_list_sends_no_secret_to_another_origin_and_deletes_nothing() {
    for edited in [
        // Another host.
        "https://attacker.example:8443",
        // The same host, another port.
        "https://quasar.example:9443",
        // The same host and port, in clear.
        "http://quasar.example:8443",
    ] {
        let rig = rig();
        let id = rig.saved("https://quasar.example:8443", everything(), true);
        let stored: Vec<Option<Vec<u8>>> = ServerSecret::ALL
            .iter()
            .map(|kind| rig.vault.raw(VaultItem::Server(id, *kind)))
            .collect();
        assert!(stored.iter().all(Option::is_some), "everything stored");

        let relaunched = relaunch_with_listed_url(&rig, id, edited);
        let opening = relaunched.opening(id).unwrap();
        assert_eq!(
            opening.trust,
            StoredTrust::default(),
            "{edited}: no pin and no acknowledgement follow the address"
        );
        assert_eq!(
            opening.warnings,
            [Warning::SavedForAnotherAddress],
            "{edited}: the person is told"
        );
        // The shell builds the player for the listed address; restore it as the shell would.
        let mut port = FakePort::new().at(&opening.origin);
        assert_eq!(
            relaunched.restore(id, &mut port, NOW),
            Restored::SignedOut,
            "{edited}"
        );
        assert!(port.restored.is_empty(), "{edited}: a token was sent");
        assert!(port.passwords.is_empty(), "{edited}: a password was sent");
        assert!(!relaunched.has_sign_in(id).unwrap(), "{edited}");
        let after: Vec<Option<Vec<u8>>> = ServerSecret::ALL
            .iter()
            .map(|kind| rig.vault.raw(VaultItem::Server(id, *kind)))
            .collect();
        assert_eq!(after, stored, "{edited}: the list deleted something");

        // Edited back: everything is usable again.
        let restored = relaunch_with_listed_url(&rig, id, "https://quasar.example:8443");
        let opening = restored.opening(id).unwrap();
        assert_eq!(opening.trust, everything(), "{edited}");
        assert!(opening.warnings.is_empty(), "{edited}");
        let mut port = FakePort::new().at(&opening.origin);
        assert_eq!(
            restored.restore(id, &mut port, NOW),
            Restored::WithToken,
            "{edited}"
        );
        assert_eq!(port.restored, ["minted"], "{edited}");
    }
}

/// Only the sign-in was stored for another address (a server with no pin): still told.
#[test]
fn origin_a_sign_in_for_another_address_alone_is_reported() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", StoredTrust::default(), false);
    let relaunched = relaunch_with_listed_url(&rig, id, "https://quasar.example:9443");
    let opening = relaunched.opening(id).unwrap();
    assert_eq!(opening.warnings, [Warning::SavedForAnotherAddress]);
    assert!(rig.item(id, ServerSecret::SessionToken), "kept");
    // A server with nothing stored elsewhere opens without a warning.
    assert!(rig.storage.opening(id).unwrap().warnings.is_empty());
}

#[test]
fn origin_an_address_spelt_differently_keeps_its_secrets() {
    for (saved, edited) in [
        (
            "https://quasar.example:8443",
            "HTTPS://Quasar.EXAMPLE:8443/",
        ),
        ("https://quasar.example", "https://quasar.example:443"),
    ] {
        let rig = rig();
        let id = rig.saved(saved, pinned(), true);
        let relaunched = relaunch_with_listed_url(&rig, id, edited);
        let opening = relaunched.opening(id).unwrap();
        assert_eq!(opening.origin, saved);
        assert_eq!(opening.trust, pinned(), "{edited}");
        let mut port = FakePort::new().at(&opening.origin);
        assert_eq!(
            relaunched.restore(id, &mut port, NOW),
            Restored::WithToken,
            "{edited}"
        );
        assert_eq!(port.restored, ["minted"]);
    }
}

#[test]
fn origin_a_record_without_an_origin_is_absent_and_deleted() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", StoredTrust::default(), false);
    // This branch's first format: no origin inside the record.
    rig.vault.put(
        VaultItem::Server(id, ServerSecret::SessionToken),
        br#"{"access_token":"first-format","expires_at_unix_ms":null}"#,
    );
    rig.vault.put(
        VaultItem::Server(id, ServerSecret::SavedPassword),
        br#"{"email":"alex@example.com","password":"first-format"}"#,
    );
    rig.vault.put(
        VaultItem::Server(id, ServerSecret::CertificatePin),
        format!(r#"{{"leaf_sha256":"{}"}}"#, hex(&PIN)).as_bytes(),
    );
    rig.vault.put(
        VaultItem::Server(id, ServerSecret::LanHttpAcknowledgement),
        br#"{"acknowledged_at_unix_ms":1}"#,
    );
    assert_eq!(
        rig.storage.opening(id).unwrap().trust,
        StoredTrust::default()
    );
    let mut port = FakePort::new();
    assert_eq!(rig.storage.restore(id, &mut port, NOW), Restored::SignedOut);
    assert!(port.restored.is_empty() && port.passwords.is_empty());
    for kind in ServerSecret::ALL {
        assert!(!rig.item(id, kind), "{kind:?} left behind");
    }
}

/// A player built for another server is handed nothing, and nothing it holds is filed under
/// this one: the check the shell's late sign-in event would otherwise have bypassed.
#[test]
fn origin_a_player_for_another_server_is_given_nothing_and_files_nothing() {
    let rig = rig();
    let a = rig.saved("https://a.example", pinned(), false);
    rig.set_token(a, "a-token", None);
    let player_for_b = || {
        let mut port = FakePort::new().at("https://b.example");
        port.minted = Some(token("b-token", None));
        port
    };

    let mut port = player_for_b();
    assert_eq!(
        rig.storage.restore(a, &mut port, NOW),
        Restored::OriginMismatch
    );
    assert!(port.restored.is_empty() && port.passwords.is_empty());

    let mut port = player_for_b();
    assert_eq!(
        rig.storage
            .sign_in(a, &mut port, credentials("b's password"), true, NOW),
        Err(StorageError::OriginMismatch)
    );
    assert!(port.passwords.is_empty(), "nothing posted");
    assert_eq!(
        rig.token(a),
        Some(token("a-token", None)),
        "a's token untouched"
    );
    assert!(
        !rig.item(a, ServerSecret::SavedPassword),
        "b's password not filed under a"
    );

    let mut port = player_for_b();
    assert_eq!(
        rig.storage.add_after_sign_in(
            new_server("https://a2.example", pinned()),
            &mut port,
            credentials("b's password"),
            true,
            NOW,
        ),
        Err(StorageError::OriginMismatch)
    );
    assert!(port.passwords.is_empty());
    assert_eq!(rig.storage.servers().len(), 1);

    // A port that cannot say where it sends is handed nothing either.
    let mut port = FakePort::new();
    port.origin = None;
    assert_eq!(
        rig.storage.restore(a, &mut port, NOW),
        Restored::OriginMismatch
    );
    assert!(port.restored.is_empty());
}

// --- concurrency: the list and the vault under one writer --------------------------------------

/// A storage shared between threads, as the shell shares it between the UI and its workers.
fn shared_rig() -> (Arc<MemVault>, Arc<MemStore>, Arc<MemStorage>) {
    let rig = rig();
    (rig.vault, rig.store, Arc::new(rig.storage))
}

/// Start `remove(id)` on another thread and give it time to finish if nothing holds it back.
fn remove_meanwhile(
    storage: &Arc<MemStorage>,
    id: ServerId,
) -> std::thread::JoinHandle<Result<(), StorageError>> {
    let storage = Arc::clone(storage);
    let remover = std::thread::spawn(move || storage.remove(id));
    std::thread::sleep(crate::timing::Duration::from_millis(150));
    remover
}

fn holds_anything(vault: &MemVault, id: ServerId) -> Vec<ServerSecret> {
    ServerSecret::ALL
        .into_iter()
        .filter(|kind| vault.holds(VaultItem::Server(id, *kind)))
        .collect()
}

/// A sign-in on a retired runtime finishes while the person removes the server: the remove
/// lands in the middle of filing the token. Nothing may be left in the vault for the removed id.
#[test]
fn remove_a_sign_in_filed_while_the_server_is_removed_leaves_no_orphan() {
    let (vault, _store, storage) = shared_rig();
    let id = match storage
        .add_after_sign_in(
            new_server("https://quasar.example", pinned()),
            &mut FakePort::new(),
            credentials("correct horse"),
            false,
            NOW,
        )
        .unwrap()
    {
        SignedIn::Yes { id, .. } => id,
        other => panic!("{other:?}"),
    };
    let remover = Arc::new(Mutex::new(None));
    let hook_storage = Arc::clone(&storage);
    let hook_remover = Arc::clone(&remover);
    *vault.on_set.lock().unwrap() = Some((
        "token",
        Box::new(move || {
            *hook_remover.lock().unwrap() = Some(remove_meanwhile(&hook_storage, id));
        }),
    ));

    let _ = storage.sign_in(
        id,
        &mut FakePort::new(),
        credentials("correct horse"),
        true,
        NOW,
    );
    let remover = remover.lock().unwrap().take().expect("the remove ran");
    remover.join().unwrap().unwrap();

    assert!(storage.server(id).is_none());
    assert_eq!(holds_anything(&vault, id), [], "orphaned vault items");
}

/// A sign-in that finishes after the server was removed files nothing at all.
#[test]
fn remove_a_sign_in_finishing_after_the_remove_files_nothing() {
    struct RemovedDuringSignIn<'a> {
        inner: FakePort,
        storage: &'a MemStorage,
        id: ServerId,
    }
    impl SignInPort for RemovedDuringSignIn<'_> {
        fn server_origin(&self) -> Option<String> {
            self.inner.server_origin()
        }
        fn has_device_key(&self) -> bool {
            self.inner.has_device_key()
        }
        fn restore(&mut self, token: &SessionToken) -> Attempt {
            self.inner.restore(token)
        }
        fn sign_in(&mut self, email: &str, password: &str) -> Attempt {
            self.storage.remove(self.id).unwrap();
            self.inner.sign_in(email, password)
        }
        fn session_token(&self) -> Option<SessionToken> {
            self.inner.session_token()
        }
        fn revoke(&mut self) {
            self.inner.revoke();
        }
    }

    // Typed sign-in.
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), false);
    let mut port = RemovedDuringSignIn {
        inner: FakePort::new(),
        storage: &rig.storage,
        id,
    };
    assert_eq!(
        rig.storage
            .sign_in(id, &mut port, credentials("correct horse"), true, NOW),
        Err(StorageError::UnknownServer)
    );
    assert_eq!(port.inner.revokes, 1, "the discarded token was not revoked");
    assert!(rig.vault.is_empty(), "{:?}", holds_anything(&rig.vault, id));

    // Restore with the saved password.
    let rig = super::tests::rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.vault
        .delete(VaultItem::Server(id, ServerSecret::SessionToken))
        .unwrap();
    let mut port = RemovedDuringSignIn {
        inner: FakePort::new(),
        storage: &rig.storage,
        id,
    };
    assert_eq!(rig.storage.restore(id, &mut port, NOW), Restored::SignedOut);
    assert_eq!(port.inner.revokes, 1, "the discarded token was not revoked");
    assert!(rig.vault.is_empty(), "{:?}", holds_anything(&rig.vault, id));
    let reopened = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    assert!(
        reopened.servers().is_empty(),
        "the removed server came back"
    );
}

/// A `touch` (last used) being written while the person removes the server must not put the
/// server back on disk.
#[test]
fn remove_a_late_last_used_write_does_not_resurrect_a_removed_server() {
    let (vault, store, storage) = shared_rig();
    let id = match storage
        .add_after_sign_in(
            new_server("https://quasar.example", pinned()),
            &mut FakePort::new(),
            credentials("correct horse"),
            false,
            NOW,
        )
        .unwrap()
    {
        SignedIn::Yes { id, .. } => id,
        other => panic!("{other:?}"),
    };
    rig_token(&storage, id);
    let remover = Arc::new(Mutex::new(None));
    let hook_storage = Arc::clone(&storage);
    let hook_remover = Arc::clone(&remover);
    // The next list write is the restore's `touch`.
    *store.on_write.lock().unwrap() = Some(Box::new(move || {
        *hook_remover.lock().unwrap() = Some(remove_meanwhile(&hook_storage, id));
    }));

    assert_eq!(
        storage.restore(id, &mut FakePort::new(), NOW),
        Restored::WithToken
    );
    let remover = remover.lock().unwrap().take().expect("the remove ran");
    remover.join().unwrap().unwrap();

    let reopened = Storage::open(Arc::clone(&vault), Arc::clone(&store));
    assert!(
        reopened.servers().is_empty(),
        "the removed server is back on disk"
    );
}

fn rig_token(storage: &MemStorage, id: ServerId) {
    storage
        .save_token(id, "https://quasar.example", &token("stored", None))
        .unwrap();
}

// --- no device key, no saved sign-in ------------------------------------------------------------

fn without_device_key() -> FakePort {
    let mut port = FakePort::new();
    port.device_key = false;
    port
}

#[test]
fn device_key_a_sign_in_without_one_is_never_persisted() {
    // Adding a server: the server and its trust are saved, the sign-in is not.
    let rig = rig();
    let outcome = rig
        .storage
        .add_after_sign_in(
            new_server("https://quasar.example", pinned()),
            &mut without_device_key(),
            credentials("correct horse"),
            true,
            NOW,
        )
        .unwrap();
    let SignedIn::Yes { id, warnings } = outcome else {
        panic!("not saved: {outcome:?}");
    };
    assert_eq!(warnings, [Warning::NoDeviceKey]);
    assert!(
        rig.item(id, ServerSecret::CertificatePin),
        "the server's trust is kept"
    );
    assert!(
        !rig.item(id, ServerSecret::SessionToken),
        "a device-less token was kept"
    );
    assert!(
        !rig.item(id, ServerSecret::SavedPassword),
        "its password was kept"
    );

    // Signing in again to a saved server: nothing is written, and the token stored before (by
    // a sign-in this one replaced) is forgotten.
    rig.set_token(id, "earlier", None);
    let outcome = rig
        .storage
        .sign_in(
            id,
            &mut without_device_key(),
            credentials("correct horse"),
            true,
            NOW,
        )
        .unwrap();
    assert!(
        matches!(&outcome, SignedIn::Yes { warnings, .. } if warnings == &[Warning::NoDeviceKey])
    );
    assert!(!rig.item(id, ServerSecret::SessionToken));
    assert!(!rig.item(id, ServerSecret::SavedPassword));
}

/// A saved password is not used without a device key: each launch would mint another token no
/// device entry can revoke. The person signs in by hand; the password stays for a run that has a
/// device key.
#[test]
fn device_key_a_saved_password_is_not_used_without_one_and_is_kept() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.vault
        .delete(VaultItem::Server(id, ServerSecret::SessionToken))
        .unwrap();
    let mut port = without_device_key();
    assert_eq!(rig.storage.restore(id, &mut port, NOW), Restored::SignedOut);
    assert!(port.passwords.is_empty(), "the saved password was posted");
    assert!(
        !rig.item(id, ServerSecret::SessionToken),
        "a device-less token was kept"
    );
    assert!(
        rig.item(id, ServerSecret::SavedPassword),
        "the person's saved password stays"
    );
}

// --- branches the first round left untested -----------------------------------------------------

/// A pin record that is there but cannot be read fails closed: the server is not opened with
/// "nothing pinned".
#[test]
fn trust_an_unreadable_pin_fails_closed() {
    for bytes in [
        b"\xff\xfe not json".to_vec(),
        br#"{"origin":"https://quasar.example","leaf_sha256":"not hex"}"#.to_vec(),
    ] {
        let rig = rig();
        let id = rig.saved("https://quasar.example", pinned(), false);
        rig.vault
            .put(VaultItem::Server(id, ServerSecret::CertificatePin), &bytes);
        assert!(
            matches!(rig.storage.opening(id), Err(StorageError::Vault(_))),
            "{:?}",
            rig.storage.opening(id)
        );
        assert!(
            rig.item(id, ServerSecret::CertificatePin),
            "left for repair"
        );
    }
}

/// The list cannot be written: the entry is still gone from this run and every vault item is
/// still deleted, and the error is returned.
#[test]
fn rule_d_remove_when_the_list_cannot_be_written() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", everything(), true);
    *rig.store.refuse_write.lock().unwrap() = true;
    assert!(matches!(
        rig.storage.remove(id),
        Err(StorageError::Store(_))
    ));
    assert!(rig.storage.server(id).is_none());
    for kind in ServerSecret::ALL {
        assert!(!rig.item(id, kind), "{kind:?} left behind");
    }
}

// --- ordering: every vault write and delete under the writer, with a re-check -------------------

/// A player whose request is slow: while it is out, `meanwhile` runs (another runtime, or the
/// person, acting on the same server), then the request answers.
struct Meanwhile<'a> {
    inner: FakePort,
    on_restore: Option<Box<dyn FnOnce() + 'a>>,
    on_sign_in: Option<Box<dyn FnOnce() + 'a>>,
}

impl<'a> Meanwhile<'a> {
    fn during_restore(inner: FakePort, meanwhile: impl FnOnce() + 'a) -> Self {
        Meanwhile {
            inner,
            on_restore: Some(Box::new(meanwhile)),
            on_sign_in: None,
        }
    }

    fn during_sign_in(inner: FakePort, meanwhile: impl FnOnce() + 'a) -> Self {
        Meanwhile {
            inner,
            on_restore: None,
            on_sign_in: Some(Box::new(meanwhile)),
        }
    }
}

impl SignInPort for Meanwhile<'_> {
    fn server_origin(&self) -> Option<String> {
        self.inner.server_origin()
    }
    fn has_device_key(&self) -> bool {
        self.inner.has_device_key()
    }
    fn restore(&mut self, token: &SessionToken) -> Attempt {
        if let Some(meanwhile) = self.on_restore.take() {
            meanwhile();
        }
        self.inner.restore(token)
    }
    fn sign_in(&mut self, email: &str, password: &str) -> Attempt {
        if let Some(meanwhile) = self.on_sign_in.take() {
            meanwhile();
        }
        self.inner.sign_in(email, password)
    }
    fn session_token(&self) -> Option<SessionToken> {
        self.inner.session_token()
    }
    fn revoke(&mut self) {
        self.inner.revoke();
    }
}

fn player_minting(access: &str) -> FakePort {
    let mut port = FakePort::new();
    port.minted = Some(token(access, None));
    port
}

fn stored_password(rig: &Rig, id: ServerId) -> Option<String> {
    rig.storage
        .read_password(id, &rig.origin(id))
        .unwrap()
        .map(|credentials| credentials.password.to_string())
}

/// (a) Runtime A restores against a slow server. Meanwhile the person opens the same server again
/// (runtime B) and signs in with a password, and B stores a fresh token. Then A's token is
/// rejected: A must delete the token it sent, not B's. The same for a rejected saved password.
#[test]
fn order_a_rejection_deletes_only_the_record_that_was_rejected() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), false);
    let mut a = Meanwhile::during_restore(FakePort::new().restoring(Attempt::Rejected), || {
        rig.storage
            .sign_in(
                id,
                &mut player_minting("b-fresh"),
                credentials("correct horse"),
                false,
                NOW,
            )
            .unwrap();
    });
    assert_eq!(rig.storage.restore(id, &mut a, NOW), Restored::SignedOut);
    assert_eq!(a.inner.restored, ["minted"], "A sent the old token");
    assert_eq!(
        rig.token(id),
        Some(token("b-fresh", None)),
        "A's rejection deleted B's fresh token"
    );

    // The saved password: A's is rejected after B saved a new one.
    let rig = super::tests::rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.vault
        .delete(VaultItem::Server(id, ServerSecret::SessionToken))
        .unwrap();
    let mut a = Meanwhile::during_sign_in(FakePort::new().signing_in(Attempt::Rejected), || {
        rig.storage
            .sign_in(
                id,
                &mut player_minting("b-fresh"),
                credentials("new password"),
                true,
                NOW,
            )
            .unwrap();
    });
    assert_eq!(rig.storage.restore(id, &mut a, NOW), Restored::SignedOut);
    assert_eq!(
        stored_password(&rig, id).as_deref(),
        Some("new password"),
        "A's rejection deleted B's new password"
    );

    // With nothing newer stored, the rejected record is deleted as before.
    let rig = super::tests::rig();
    let id = rig.saved("https://quasar.example", pinned(), false);
    let mut port = FakePort::new().restoring(Attempt::Rejected);
    assert_eq!(rig.storage.restore(id, &mut port, NOW), Restored::SignedOut);
    assert!(!rig.item(id, ServerSecret::SessionToken));
}

/// (b) A restore is in flight when the person signs out. It then succeeds: neither a refreshed
/// token nor the token a saved password minted may be stored again.
#[test]
fn order_b_a_restore_finishing_after_a_sign_out_keeps_nothing() {
    // The token path, with a refreshed token.
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    let mut inner = FakePort::new();
    inner.refreshed = Some(token("refreshed", None));
    let mut a = Meanwhile::during_restore(inner, || {
        rig.storage
            .sign_out(rig.storage.begin_sign_out(id))
            .unwrap();
    });
    // Discarded, so revoked (#337 (3)).
    assert_eq!(rig.storage.restore(id, &mut a, NOW), Restored::SignedOut);
    assert_eq!(a.inner.revokes, 1, "the refreshed token was not revoked");
    assert!(
        !rig.item(id, ServerSecret::SessionToken),
        "the refreshed token was stored after the sign-out"
    );
    assert!(!rig.item(id, ServerSecret::SavedPassword));

    // The saved-password path.
    let rig = super::tests::rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.vault
        .delete(VaultItem::Server(id, ServerSecret::SessionToken))
        .unwrap();
    let mut a = Meanwhile::during_sign_in(FakePort::new(), || {
        rig.storage
            .sign_out(rig.storage.begin_sign_out(id))
            .unwrap();
    });
    assert_eq!(rig.storage.restore(id, &mut a, NOW), Restored::SignedOut);
    assert_eq!(a.inner.revokes, 1, "the minted token was not revoked");
    assert_eq!(
        holds_anything(&rig.vault, id),
        [ServerSecret::CertificatePin],
        "a sign-in was stored after the sign-out"
    );
}

/// The same for a typed sign-in the person signed out of before it finished.
#[test]
fn order_b_a_typed_sign_in_finishing_after_a_sign_out_keeps_nothing() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), false);
    let mut port = Meanwhile::during_sign_in(player_minting("late"), || {
        rig.storage
            .sign_out(rig.storage.begin_sign_out(id))
            .unwrap();
    });
    assert_eq!(
        rig.storage
            .sign_in(id, &mut port, credentials("correct horse"), true, NOW),
        Err(StorageError::Superseded)
    );
    assert_eq!(port.inner.revokes, 1, "the discarded token was not revoked");
    assert_eq!(
        holds_anything(&rig.vault, id),
        [ServerSecret::CertificatePin]
    );
}

/// (c) The person signs out, and the forget is queued; before it runs they sign in again. The
/// forget must remove only what was stored when they asked, not the new sign-in.
#[test]
fn order_c_a_queued_sign_out_never_erases_a_later_sign_in() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    let request = rig.storage.begin_sign_out(id);
    rig.storage
        .sign_in(
            id,
            &mut player_minting("after"),
            credentials("after"),
            true,
            NOW,
        )
        .unwrap();
    rig.storage.sign_out(request).unwrap();
    assert_eq!(
        rig.token(id),
        Some(token("after", None)),
        "the sign-out erased the later sign-in"
    );
    assert_eq!(stored_password(&rig, id).as_deref(), Some("after"));

    // With no sign-in since, it forgets everything, as always.
    let request = rig.storage.begin_sign_out(id);
    rig.storage.sign_out(request).unwrap();
    assert!(!rig.storage.has_sign_in(id).unwrap());
}

/// (c), with threads: the later sign-in is filed while the sign-out is deleting. The sign-out's
/// check and its deletes are one step under the writer lock, so the sign-in is filed after
/// them and survives; without the lock it lands in between and is erased.
#[test]
fn order_c_a_sign_in_filed_during_the_sign_out_survives_it() {
    let (vault, _store, storage) = shared_rig();
    let SignedIn::Yes { id, .. } = storage
        .add_after_sign_in(
            new_server("https://quasar.example", pinned()),
            &mut FakePort::new(),
            credentials("correct horse"),
            true,
            NOW,
        )
        .unwrap()
    else {
        panic!("not saved");
    };
    let request = storage.begin_sign_out(id);
    let signer = Arc::new(Mutex::new(None));
    let hook_storage = Arc::clone(&storage);
    let hook_signer = Arc::clone(&signer);
    *vault.on_delete.lock().unwrap() = Some((
        "token",
        Box::new(move || {
            let storage = Arc::clone(&hook_storage);
            *hook_signer.lock().unwrap() = Some(std::thread::spawn(move || {
                storage.sign_in(
                    id,
                    &mut player_minting("after"),
                    credentials("after"),
                    true,
                    NOW,
                )
            }));
            std::thread::sleep(crate::timing::Duration::from_millis(150));
        }),
    ));

    storage.sign_out(request).unwrap();
    let signer = signer.lock().unwrap().take().expect("the sign-in ran");
    assert!(matches!(signer.join().unwrap(), Ok(SignedIn::Yes { .. })));
    assert_eq!(
        storage.read_token(id, "https://quasar.example").unwrap(),
        Some(token("after", None)),
        "the sign-out erased a sign-in filed while it ran"
    );
}

/// Between asking to sign out and the forget landing (or after it failed), nothing stored is
/// restored.
#[test]
fn order_nothing_is_restored_after_a_sign_out_whose_delete_has_not_landed() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    let request = rig.storage.begin_sign_out(id);
    let mut port = FakePort::new();
    assert_eq!(rig.storage.restore(id, &mut port, NOW), Restored::SignedOut);
    assert!(port.restored.is_empty() && port.passwords.is_empty());
    rig.storage.sign_out(request).unwrap();
    assert!(!rig.storage.has_sign_in(id).unwrap());
}

// --- follow-ups (#336) ---------------------------------------------------------------------------

/// #336 (1): a sign-in made without a device key stores nothing, so it is not a keep: a sign-out
/// asked for before it still forgets the password saved earlier, and a later run that has a
/// device key restores nothing.
#[test]
fn keep_a_sign_in_without_a_device_key_does_not_shield_a_queued_sign_out() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    let request = rig.storage.begin_sign_out(id);
    let outcome = rig
        .storage
        .sign_in(
            id,
            &mut without_device_key(),
            credentials("typed"),
            true,
            NOW,
        )
        .unwrap();
    assert!(
        matches!(&outcome, SignedIn::Yes { warnings, .. } if warnings == &[Warning::NoDeviceKey]),
        "{outcome:?}"
    );
    rig.storage.sign_out(request).unwrap();
    assert!(
        !rig.item(id, ServerSecret::SavedPassword),
        "the password saved before the sign-out survived it"
    );
    let reopened = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    let mut port = FakePort::new();
    assert_eq!(reopened.restore(id, &mut port, NOW), Restored::SignedOut);
    assert!(port.passwords.is_empty(), "the old password was posted");
}

/// #336 (5): runtime A (retired, or the launch restore) restores against a slow server; meanwhile
/// the person signs in by hand (B) and B's token is kept. A then succeeds and holds a refreshed
/// token: it must not overwrite B's, which began later.
#[test]
fn order_d_a_slow_restore_never_overwrites_a_newer_sign_in() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), false);
    let mut inner = FakePort::new();
    inner.refreshed = Some(token("a-refreshed", None));
    let mut a = Meanwhile::during_restore(inner, || {
        rig.storage
            .sign_in(
                id,
                &mut player_minting("b-fresh"),
                credentials("correct horse"),
                false,
                NOW,
            )
            .unwrap();
    });
    assert_eq!(rig.storage.restore(id, &mut a, NOW), Restored::SignedOut);
    assert_eq!(
        a.inner.revokes, 1,
        "the discarded refreshed token was not revoked"
    );
    assert_eq!(
        rig.token(id),
        Some(token("b-fresh", None)),
        "a slow restore overwrote the newer sign-in's token"
    );

    // The same for a slow saved-password restore.
    let rig = super::tests::rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.vault
        .delete(VaultItem::Server(id, ServerSecret::SessionToken))
        .unwrap();
    let mut a = Meanwhile::during_sign_in(player_minting("a-late"), || {
        rig.storage
            .sign_in(
                id,
                &mut player_minting("b-fresh"),
                credentials("new password"),
                true,
                NOW,
            )
            .unwrap();
    });
    assert_eq!(rig.storage.restore(id, &mut a, NOW), Restored::SignedOut);
    assert_eq!(
        a.inner.revokes, 1,
        "the discarded minted token was not revoked"
    );
    assert_eq!(rig.token(id), Some(token("b-fresh", None)));
    assert_eq!(stored_password(&rig, id).as_deref(), Some("new password"));
}

/// #337 (5): a newer typed sign-in that could store nothing (no device key: it deletes the old
/// token as replaced, and keeps nothing) is still the person's newest intent. An older restore
/// that finishes after it must not store its token, which would bring back the old session at
/// the next launch, possibly another account than the one just typed.
#[test]
fn order_d_a_typed_sign_in_that_stored_nothing_still_shuts_out_an_older_restore() {
    // The token path: A's refreshed token.
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), false);
    let mut inner = FakePort::new();
    inner.refreshed = Some(token("a-refreshed", None));
    let mut a = Meanwhile::during_restore(inner, || {
        rig.storage
            .sign_in(
                id,
                &mut without_device_key(),
                credentials("typed"),
                false,
                NOW,
            )
            .unwrap();
    });
    assert_eq!(rig.storage.restore(id, &mut a, NOW), Restored::SignedOut);
    assert_eq!(
        rig.token(id),
        None,
        "an older restore stored after the newer typed sign-in"
    );
    assert_eq!(a.inner.revokes, 1);

    // The saved-password path: A's minted token and the password it used.
    let rig = super::tests::rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.vault
        .delete(VaultItem::Server(id, ServerSecret::SessionToken))
        .unwrap();
    let mut a = Meanwhile::during_sign_in(player_minting("a-late"), || {
        rig.storage
            .sign_in(
                id,
                &mut without_device_key(),
                credentials("typed"),
                false,
                NOW,
            )
            .unwrap();
    });
    assert_eq!(rig.storage.restore(id, &mut a, NOW), Restored::SignedOut);
    assert_eq!(rig.token(id), None, "the older restore's token was stored");
    assert_eq!(
        stored_password(&rig, id),
        None,
        "the older restore's password was stored"
    );
}

/// #336 (5), the other order: the person's sign-in (B) began after the restore (A) and is still
/// out when A keeps its refreshed token. B began later, so B is kept: an older attempt that kept
/// something never shuts out a newer one.
///
/// What this guards (#337 (6)): it fails under the stricter wrong rule "nothing may be kept if
/// anything was kept since the attempt began" (`now.keeps != started.keeps` in `may_keep`), which
/// would refuse B here. It does not guard the "newest begun wins" order itself (it passes with the
/// `kept_attempt` check removed, because B also stores last); that is
/// `order_d_a_slow_restore_never_overwrites_a_newer_sign_in`'s job.
#[test]
fn order_d_an_older_restore_keeping_first_does_not_shut_out_a_newer_sign_in() {
    let (_vault, _store, storage) = shared_rig();
    let SignedIn::Yes { id, .. } = storage
        .add_after_sign_in(
            new_server("https://quasar.example", pinned()),
            &mut FakePort::new(),
            credentials("correct horse"),
            false,
            NOW,
        )
        .unwrap()
    else {
        panic!("not saved");
    };
    // A's restore is held at the server until B's sign-in is out, then finishes first.
    let (a_out_tx, a_out) = std::sync::mpsc::channel::<()>();
    let (go_tx, go) = std::sync::mpsc::channel::<()>();
    let (a_done_tx, a_done) = std::sync::mpsc::channel::<()>();
    let a_storage = Arc::clone(&storage);
    let a = std::thread::spawn(move || {
        struct Held {
            inner: FakePort,
            out: std::sync::mpsc::Sender<()>,
            go: std::sync::mpsc::Receiver<()>,
        }
        impl SignInPort for Held {
            fn server_origin(&self) -> Option<String> {
                self.inner.server_origin()
            }
            fn has_device_key(&self) -> bool {
                true
            }
            fn restore(&mut self, token: &SessionToken) -> Attempt {
                self.out.send(()).unwrap();
                self.go.recv().unwrap();
                self.inner.restore(token)
            }
            fn sign_in(&mut self, email: &str, password: &str) -> Attempt {
                self.inner.sign_in(email, password)
            }
            fn session_token(&self) -> Option<SessionToken> {
                self.inner.session_token()
            }
            fn revoke(&mut self) {
                self.inner.revoke();
            }
        }
        let mut inner = FakePort::new();
        inner.refreshed = Some(token("a-refreshed", None));
        let mut port = Held {
            inner,
            out: a_out_tx,
            go,
        };
        let restored = a_storage.restore(id, &mut port, NOW);
        a_done_tx.send(()).unwrap();
        restored
    });
    a_out.recv().unwrap();
    let a_storage = Arc::clone(&storage);
    let mut b = Meanwhile::during_sign_in(player_minting("b-fresh"), move || {
        go_tx.send(()).unwrap();
        // A finishes and keeps its refreshed token while B's request is out.
        a_done.recv().unwrap();
        assert_eq!(
            a_storage.read_token(id, "https://quasar.example").unwrap(),
            Some(token("a-refreshed", None)),
            "A did not keep first: the test proves nothing"
        );
    });
    // Wait for A inside B's request: B began after A.
    let outcome = storage.sign_in(id, &mut b, credentials("correct horse"), false, NOW);
    assert_eq!(a.join().unwrap(), Restored::WithToken);
    assert!(matches!(outcome, Ok(SignedIn::Yes { .. })), "{outcome:?}");
    assert_eq!(
        storage.read_token(id, "https://quasar.example").unwrap(),
        Some(token("b-fresh", None)),
        "the older restore shut out the newer sign-in"
    );
}

/// #337 (6): a keep counts only when something was stored. A typed sign-in whose token the vault
/// refused, with no password stored, kept nothing: a sign-out asked for before it still records
/// the sign-out and fences what it could not delete, so the next launch does not sign in with
/// the password saved before the sign-out.
#[test]
fn keep_a_sign_in_that_stored_nothing_is_not_a_keep() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    let request = rig.storage.begin_sign_out(id);
    rig.vault.refuse_set("token");
    rig.vault.refuse_delete("password");
    let outcome = rig
        .storage
        .sign_in(
            id,
            &mut player_minting("typed"),
            credentials("typed"),
            false,
            NOW,
        )
        .unwrap();
    assert!(
        matches!(&outcome, SignedIn::Yes { warnings, .. }
            if matches!(warnings[..], [Warning::TokenNotSaved(_), Warning::PasswordNotDeleted(_)])),
        "{outcome:?}"
    );
    rig.vault.refuse_set.lock().unwrap().clear();
    let error = rig
        .storage
        .sign_out(request)
        .expect_err("the sign-out was skipped as if a sign-in had been kept since");
    assert!(error.recorded_in_vault);
    rig.vault.refuse_delete.lock().unwrap().clear();

    let relaunched = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    let mut port = FakePort::new();
    assert_eq!(relaunched.restore(id, &mut port, NOW), Restored::SignedOut);
    assert!(
        port.passwords.is_empty(),
        "the password saved before the sign-out was posted"
    );
}

/// #337 (7): "will be forgotten when Photon restarts" is said only when it is true. Clearing the
/// mark fails but the last-used write after it lands (it carries the whole list, mark cleared):
/// the disk has no mark and nothing is said. Both fail: the mark is still on disk, and it is said.
#[test]
fn durable_the_mark_not_cleared_warning_is_raised_only_when_the_disk_still_has_it() {
    let sign_in = |storage: &MemStorage, id| match storage
        .sign_in(
            id,
            &mut player_minting("after"),
            credentials("after"),
            false,
            NOW,
        )
        .unwrap()
    {
        SignedIn::Yes { warnings, .. } => warnings,
        other => panic!("{other:?}"),
    };
    let mark_warning = |warnings: &[Warning]| {
        warnings
            .iter()
            .any(|w| matches!(w, Warning::SignOutMarkNotCleared(_)))
    };

    // The second write lands.
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), false);
    let relaunched = relaunch_with_mark(&rig, id, true);
    *rig.store.fail_writes.lock().unwrap() = 1;
    let warnings = sign_in(&relaunched, id);
    assert!(
        !marked_signed_out(&rig.store, id),
        "the mark is still on disk"
    );
    assert!(
        !mark_warning(&warnings),
        "warned of a mark no longer on disk: {warnings:?}"
    );

    // Neither lands.
    let rig = super::tests::rig();
    let id = rig.saved("https://quasar.example", pinned(), false);
    let relaunched = relaunch_with_mark(&rig, id, true);
    *rig.store.fail_writes.lock().unwrap() = 2;
    let warnings = sign_in(&relaunched, id);
    assert!(marked_signed_out(&rig.store, id));
    assert!(mark_warning(&warnings), "not warned: {warnings:?}");
}

/// Whether the list on disk marks `id` as signed out.
fn marked_signed_out(store: &MemStore, id: ServerId) -> bool {
    let bytes = store.bytes.lock().unwrap().clone().unwrap();
    let file: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    file["servers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|server| server["id"] == serde_json::Value::String(id.to_string()))
        .is_some_and(|server| server["signed_out"] == serde_json::Value::Bool(true))
}

/// Whether the vault holds the record of a sign-out of `id` (the tombstone) in place of its token.
fn tombstoned(rig: &Rig, id: ServerId) -> bool {
    rig.vault
        .raw(VaultItem::Server(id, ServerSecret::SessionToken))
        .is_some_and(|bytes| serde_json::from_slice::<SignedOutRecord>(&bytes).is_ok())
}

/// Set or clear `id`'s sign-out mark in the list file, as another process (a sync tool, a restored
/// backup) could, and open it again over the same vault: the next launch.
fn relaunch_with_mark(rig: &Rig, id: ServerId, signed_out: bool) -> MemStorage {
    let bytes = rig.store.bytes.lock().unwrap().clone().unwrap();
    let mut file: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    for server in file["servers"].as_array_mut().unwrap() {
        if server["id"] == serde_json::Value::String(id.to_string()) {
            server["signed_out"] = serde_json::Value::Bool(signed_out);
        }
    }
    *rig.store.bytes.lock().unwrap() = Some(serde_json::to_vec(&file).unwrap());
    Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store))
}

/// #337 (1): the sign-out's deletes fail (a refusing Keychain) after the vault recorded the
/// sign-out. The next launch does not sign back in with what is still stored, and finishes the
/// deletes on the vault's word; the launch after has nothing left to finish or say.
#[test]
fn durable_a_sign_out_whose_delete_failed_is_finished_at_the_next_launch() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.vault.refuse_delete("token");
    rig.vault.refuse_delete("password");
    let error = rig
        .storage
        .sign_out(rig.storage.begin_sign_out(id))
        .unwrap_err();
    assert!(error.recorded_in_vault, "{error}");
    assert!(
        tombstoned(&rig, id),
        "the vault did not record the sign-out"
    );
    assert!(
        rig.item(id, ServerSecret::SavedPassword),
        "the delete failed"
    );
    assert!(marked_signed_out(&rig.store, id), "not marked on disk");

    // The next launch, with a Keychain that works again.
    rig.vault.refuse_delete.lock().unwrap().clear();
    let relaunched = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    let mut port = FakePort::new();
    assert_eq!(relaunched.restore(id, &mut port, NOW), Restored::SignedOut);
    assert!(
        port.restored.is_empty() && port.passwords.is_empty(),
        "a sign-out was undone by a restart"
    );
    assert_eq!(
        relaunched.finish_sign_outs(),
        FinishedSignOuts {
            finished: vec![id],
            error: None
        }
    );
    assert_eq!(
        holds_anything(&rig.vault, id),
        [ServerSecret::CertificatePin],
        "not finished, or the pin went with it"
    );
    assert!(!marked_signed_out(&rig.store, id), "the mark outlived it");
    let again = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    assert_eq!(again.finish_sign_outs(), FinishedSignOuts::default());
}

/// #337 (1): the process dies after the vault recorded the sign-out and before the deletes ran
/// (force-quit, power loss, the quit budget). Nothing is restored, and the next launch finishes
/// the deletes.
#[test]
fn durable_a_sign_out_cut_short_after_the_tombstone_is_finished_at_the_next_launch() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    *rig.vault.on_delete.lock().unwrap() = Some((
        "password",
        Box::new(|| panic!("the process died before the delete")),
    ));
    let request = rig.storage.begin_sign_out(id);
    let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = rig.storage.sign_out(request);
    }));
    assert!(died.is_err());
    assert!(tombstoned(&rig, id));
    assert!(rig.item(id, ServerSecret::SavedPassword));

    let relaunched = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    let mut port = FakePort::new();
    assert_eq!(relaunched.restore(id, &mut port, NOW), Restored::SignedOut);
    assert!(port.passwords.is_empty(), "the password was posted");
    assert_eq!(relaunched.finish_sign_outs().finished, [id]);
    assert_eq!(
        holds_anything(&rig.vault, id),
        [ServerSecret::CertificatePin],
        "not finished"
    );
}

/// #337 (1): a sign-out whose deletes all land leaves no record and no mark: the next launch has
/// nothing to finish and nothing to say.
#[test]
fn durable_a_finished_sign_out_leaves_nothing_behind() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.storage
        .sign_out(rig.storage.begin_sign_out(id))
        .unwrap();
    assert_eq!(
        holds_anything(&rig.vault, id),
        [ServerSecret::CertificatePin]
    );
    assert!(!marked_signed_out(&rig.store, id));
    let relaunched = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    assert_eq!(relaunched.finish_sign_outs(), FinishedSignOuts::default());
    assert_eq!(
        relaunched.restore(id, &mut FakePort::new(), NOW),
        Restored::SignedOut
    );
}

/// #337 (1), the Must: a list that marks a sign-out the vault never recorded (planted by another
/// process, a sync tool, a restored backup) is not a wipe primitive. Launch after launch the
/// restore refuses and says why, and the token and saved password are still in the vault.
#[test]
fn durable_a_planted_mark_deletes_nothing() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    for _launch in 0..2 {
        let relaunched = relaunch_with_mark(&rig, id, true);
        assert_eq!(relaunched.finish_sign_outs(), FinishedSignOuts::default());
        let mut port = FakePort::new();
        assert_eq!(
            relaunched.restore(id, &mut port, NOW),
            Restored::ListedAsSignedOut
        );
        assert!(
            port.restored.is_empty() && port.passwords.is_empty(),
            "a secret was used on the list's word"
        );
        assert!(
            rig.item(id, ServerSecret::SessionToken),
            "the list alone deleted the token"
        );
        assert!(
            rig.item(id, ServerSecret::SavedPassword),
            "the list alone deleted the saved password"
        );
    }
}

/// #337 (1): the vault's record makes the restore refuse by itself: clearing the mark in the file
/// does not re-enable a restore of what the sign-out could not delete.
#[test]
fn durable_clearing_the_mark_does_not_undo_a_sign_out_the_vault_recorded() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.vault.refuse_delete("password");
    assert!(rig
        .storage
        .sign_out(rig.storage.begin_sign_out(id))
        .is_err());
    assert!(tombstoned(&rig, id) && rig.item(id, ServerSecret::SavedPassword));

    let relaunched = relaunch_with_mark(&rig, id, false);
    assert!(!marked_signed_out(&rig.store, id));
    let mut port = FakePort::new();
    assert_eq!(relaunched.restore(id, &mut port, NOW), Restored::SignedOut);
    assert!(
        port.passwords.is_empty(),
        "clearing the mark undid the sign-out"
    );
}

/// #337 (1): the vault refused the record at sign-out, and then the deletes: only the list's mark
/// is left. The restore refuses, the launch deletes nothing, and the person's next kept sign-in
/// replaces the old records and clears the mark.
#[test]
fn durable_a_mark_without_the_vaults_record_refuses_and_deletes_nothing() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.vault.refuse_set("token");
    rig.vault.refuse_delete("token");
    rig.vault.refuse_delete("password");
    let error = rig
        .storage
        .sign_out(rig.storage.begin_sign_out(id))
        .unwrap_err();
    assert!(!error.recorded_in_vault);
    assert!(marked_signed_out(&rig.store, id));
    rig.vault.refuse_set.lock().unwrap().clear();
    rig.vault.refuse_delete.lock().unwrap().clear();

    let relaunched = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    assert_eq!(relaunched.finish_sign_outs(), FinishedSignOuts::default());
    assert!(rig.item(id, ServerSecret::SessionToken));
    assert!(rig.item(id, ServerSecret::SavedPassword));
    let mut port = FakePort::new();
    assert_eq!(
        relaunched.restore(id, &mut port, NOW),
        Restored::ListedAsSignedOut
    );
    assert!(port.restored.is_empty() && port.passwords.is_empty());

    relaunched
        .sign_in(
            id,
            &mut player_minting("after"),
            credentials("after"),
            false,
            NOW,
        )
        .unwrap();
    assert!(!marked_signed_out(&rig.store, id));
    assert_eq!(rig.token(id), Some(token("after", None)));
    assert!(!rig.item(id, ServerSecret::SavedPassword), "opted out");
}

/// #337 (1): a kept sign-in replaces the vault's record with its token and clears the mark, so it
/// is restored next time; one that kept nothing (no device key) leaves both.
#[test]
fn durable_a_kept_sign_in_clears_the_record_and_the_mark() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    rig.vault.refuse_delete("password");
    let _ = rig.storage.sign_out(rig.storage.begin_sign_out(id));
    rig.vault.refuse_delete.lock().unwrap().clear();
    assert!(tombstoned(&rig, id) && marked_signed_out(&rig.store, id));

    // Not kept: both stay.
    rig.storage
        .sign_in(
            id,
            &mut without_device_key(),
            credentials("typed"),
            false,
            NOW,
        )
        .unwrap();
    assert!(
        tombstoned(&rig, id),
        "erased by a sign-in that kept nothing"
    );
    assert!(
        marked_signed_out(&rig.store, id),
        "cleared by a sign-in that was not kept"
    );

    // Kept: both go, and the next launch restores the new sign-in.
    rig.storage
        .sign_in(
            id,
            &mut player_minting("after"),
            credentials("after"),
            false,
            NOW,
        )
        .unwrap();
    assert!(!tombstoned(&rig, id), "a kept sign-in left the record");
    assert!(
        !marked_signed_out(&rig.store, id),
        "a kept sign-in left the mark"
    );
    let relaunched = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    assert_eq!(relaunched.finish_sign_outs(), FinishedSignOuts::default());
    let mut port = FakePort::new();
    assert_eq!(relaunched.restore(id, &mut port, NOW), Restored::WithToken);
    assert_eq!(port.restored, ["after"]);
}

/// #336 (3): the "saved for a different address" warning is about a sign-in that was not used. A
/// pin or acknowledgement stored for another origin is not applied and says so in
/// `trust_for_another_address` (the shell reviews the certificate again), but raises no warning.
#[test]
fn origin_only_a_sign_in_for_another_address_raises_the_warning() {
    let rig = rig();
    let id = rig.saved("https://quasar.example:8443", everything(), false);
    let relaunched = relaunch_with_listed_url(&rig, id, "https://quasar.example:9443");
    // A sign-in for the listed origin; the pin and the acknowledgement are for the old one.
    relaunched
        .save_token(id, "https://quasar.example:9443", &token("new", None))
        .unwrap();
    let opening = relaunched.opening(id).unwrap();
    assert_eq!(opening.warnings, [], "a pin for another address raised it");
    assert_eq!(opening.trust, StoredTrust::default(), "not applied");
    assert!(opening.trust_for_another_address);
    let mut port = FakePort::new().at(&opening.origin);
    assert_eq!(relaunched.restore(id, &mut port, NOW), Restored::WithToken);

    // A server whose records all match needs no second review.
    let rig = super::tests::rig();
    let id = rig.saved("https://quasar.example:8443", everything(), false);
    let opening = rig.storage.opening(id).unwrap();
    assert!(!opening.trust_for_another_address);
    assert_eq!(opening.trust, everything());
}

/// #336 (3): a sign-in the person types and that is kept at the listed origin deletes what the
/// server still holds for another origin; a restore, or a sign-in that was not kept, does not.
#[test]
fn origin_a_kept_typed_sign_in_deletes_records_for_another_address() {
    let new_origin = "https://quasar.example:9443";
    let rig = rig();
    let id = rig.saved("https://quasar.example:8443", everything(), true);
    let relaunched = relaunch_with_listed_url(&rig, id, new_origin);

    // Not kept (no device key): nothing for the old origin is deleted.
    relaunched
        .sign_in(
            id,
            &mut without_device_key().at(new_origin),
            credentials("typed"),
            true,
            NOW,
        )
        .unwrap();
    assert!(rig.item(id, ServerSecret::CertificatePin));
    assert!(rig.item(id, ServerSecret::LanHttpAcknowledgement));

    // A restore (with a password saved for the new origin) is not the person's act: kept.
    relaunched
        .save_password(id, new_origin, &credentials("saved here"))
        .unwrap();
    let mut port = FakePort::new().at(new_origin);
    assert_eq!(
        relaunched.restore(id, &mut port, NOW),
        Restored::WithSavedPassword
    );
    assert!(
        rig.item(id, ServerSecret::CertificatePin),
        "a restore deleted it"
    );

    // Kept, typed: the old origin's pin and acknowledgement go.
    relaunched
        .sign_in(
            id,
            &mut player_minting("typed").at(new_origin),
            credentials("typed"),
            false,
            NOW,
        )
        .unwrap();
    assert!(
        !rig.item(id, ServerSecret::CertificatePin),
        "stale pin kept"
    );
    assert!(
        !rig.item(id, ServerSecret::LanHttpAcknowledgement),
        "stale acknowledgement kept"
    );
    let opening = relaunched.opening(id).unwrap();
    assert!(opening.warnings.is_empty());
    assert!(!opening.trust_for_another_address);
}

/// #336 (3): records for the listed origin are never treated as stale.
#[test]
fn origin_a_kept_typed_sign_in_keeps_records_for_its_own_address() {
    let rig = rig();
    let id = rig.saved("https://quasar.example:8443", everything(), false);
    rig.storage
        .sign_in(
            id,
            &mut player_minting("again").at("https://quasar.example:8443"),
            credentials("typed"),
            false,
            NOW,
        )
        .unwrap();
    assert_eq!(rig.storage.opening(id).unwrap().trust, everything());
}

/// #336 (3), #337 (2): trust the person accepts again for a saved server (the certificate review
/// or the plain-HTTP warning, re-run because what was stored was for another address) is stored
/// for the listed origin, and the pin and acknowledgement left for the other origin go with that
/// acceptance, so the next open needs no review; the token and saved password stay. Nothing is
/// stored if the address moved.
#[test]
fn trust_accepted_again_is_stored_for_the_listed_origin() {
    let new_origin = "https://quasar.example:9443";
    let rig = rig();
    // A pin and an acknowledgement for the old origin.
    let id = rig.saved("https://quasar.example:8443", everything(), true);
    let relaunched = relaunch_with_listed_url(&rig, id, new_origin);
    assert!(relaunched.opening(id).unwrap().trust_for_another_address);
    // The person accepts a pin only: the old acknowledgement would otherwise stay "for another
    // address" and send them through the review at every launch.
    let accepted = StoredTrust {
        leaf_sha256: Some([9; 32]),
        lan_http_acknowledged: false,
    };
    relaunched
        .save_trust(id, new_origin, &accepted, NOW)
        .unwrap();
    let opening = relaunched.opening(id).unwrap();
    assert_eq!(opening.trust.leaf_sha256, Some([9; 32]));
    assert!(
        !opening.trust_for_another_address,
        "the next open reviews again"
    );
    assert!(!rig.item(id, ServerSecret::LanHttpAcknowledgement));
    // The sign-in for the old origin is not trust: a kept sign-in clears it, not this.
    assert!(rig.item(id, ServerSecret::SessionToken));
    assert!(rig.item(id, ServerSecret::SavedPassword));
    // And the next launch needs no review either.
    let again = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    assert!(!again.opening(id).unwrap().trust_for_another_address);

    assert_eq!(
        relaunched.save_trust(id, "https://elsewhere.example", &accepted, NOW),
        Err(StorageError::UnknownServer),
        "trust stored for an address the server is not listed under"
    );
}

/// #336 (4): one entry per normalised origin. Every spelling of a saved origin resolves to it.
#[test]
fn same_origin_every_spelling_resolves_to_the_saved_entry() {
    let rig = rig();
    let a = rig.saved("https://quasar.example:8443", pinned(), false);
    let b = rig.saved("https://media.example", pinned(), false);
    for spelling in [
        "https://quasar.example:8443",
        "HTTPS://Quasar.EXAMPLE:8443/",
        "quasar.example:8443",
        " https://quasar.example:8443/ ",
    ] {
        assert_eq!(
            rig.storage.saved_at(spelling).map(|server| server.id),
            Some(a),
            "{spelling}"
        );
    }
    for spelling in [
        "https://media.example:443",
        "media.example",
        "https://MEDIA.example/",
    ] {
        assert_eq!(
            rig.storage.saved_at(spelling).map(|server| server.id),
            Some(b),
            "{spelling}"
        );
    }
    for other in [
        "https://quasar.example:9443",
        "http://quasar.example:8443",
        "https://quasar.example",
        "not an address at all",
    ] {
        assert_eq!(rig.storage.saved_at(other), None, "{other}");
    }
}

/// #336 (4): adding an origin that is already listed is refused before anything is posted, and
/// again under the writer lock if it was listed while the sign-in was out.
#[test]
fn same_origin_a_second_entry_is_never_added() {
    let rig = rig();
    let id = rig.saved("https://quasar.example:8443", pinned(), true);
    let before = rig.vault.items.lock().unwrap().len();
    let mut port = FakePort::new().at("https://quasar.example:8443");
    assert_eq!(
        rig.storage.add_after_sign_in(
            new_server("HTTPS://quasar.example:8443/", StoredTrust::default()),
            &mut port,
            credentials("again"),
            true,
            NOW,
        ),
        Err(StorageError::AlreadySaved(id))
    );
    assert!(port.passwords.is_empty(), "the password was posted");
    assert_eq!(rig.storage.servers().len(), 1);
    assert_eq!(rig.vault.items.lock().unwrap().len(), before);

    // Listed by another add while this one's sign-in was out.
    let rig = super::tests::rig();
    let mut port = Meanwhile::during_sign_in(FakePort::new(), || {
        rig.saved("https://quasar.example", pinned(), false);
    });
    let outcome = rig.storage.add_after_sign_in(
        new_server("https://quasar.example:443", StoredTrust::default()),
        &mut port,
        credentials("again"),
        true,
        NOW,
    );
    let listed = rig.storage.servers();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(outcome, Err(StorageError::AlreadySaved(listed[0].id)));
    let ids: HashSet<ServerId> = rig
        .vault
        .items
        .lock()
        .unwrap()
        .keys()
        .filter_map(|item| match item {
            VaultItem::Server(id, _) => Some(*id),
            VaultItem::DeviceKey => None,
        })
        .collect();
    assert_eq!(
        ids,
        HashSet::from([listed[0].id]),
        "items filed for a refused entry"
    );
}

/// #336 (4): a list that already holds two entries for one origin (an earlier build, a hand
/// edit) loads: the first is kept, the second is set aside in the list file (not shown, not
/// lost), the person is told, and nothing is deleted from the vault for it.
#[test]
fn same_origin_a_list_with_a_duplicate_loads_and_sets_the_second_aside() {
    let rig = rig();
    let first = rig.saved("https://quasar.example:8443", pinned(), true);
    let second = rig.saved("https://media.example", everything(), true);
    // An earlier build saved the same origin twice: point the second at the first's origin.
    let relaunched = relaunch_with_listed_url(&rig, second, "HTTPS://quasar.example:8443/");
    assert_eq!(
        relaunched
            .servers()
            .iter()
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        [first]
    );
    assert_eq!(relaunched.load_problem(), None);
    assert!(
        relaunched.set_aside_notice().is_some(),
        "the person is told"
    );
    assert_eq!(
        relaunched
            .set_aside()
            .iter()
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        [second]
    );
    for kind in ServerSecret::ALL {
        assert!(
            rig.item(second, kind),
            "{kind:?} of the set-aside entry deleted"
        );
    }
    // Nothing is lost on the next write, nor on the launch after it.
    relaunched
        .sign_in(
            first,
            &mut FakePort::new().at("https://quasar.example:8443"),
            credentials("typed"),
            false,
            NOW,
        )
        .unwrap();
    let text = String::from_utf8(rig.store.bytes.lock().unwrap().clone().unwrap()).unwrap();
    assert!(
        text.contains(&second.to_string()),
        "the set-aside entry was dropped: {text}"
    );
    let again = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    assert_eq!(
        again.servers().iter().map(|s| s.id).collect::<Vec<_>>(),
        [first]
    );
    assert!(again.set_aside_notice().is_some());
    assert!(rig.item(second, ServerSecret::SessionToken));
}

/// A rig with two entries for one origin: the second is set aside at the relaunch returned.
fn with_a_duplicate() -> (Rig, ServerId, ServerId, MemStorage) {
    let rig = rig();
    let first = rig.saved("https://quasar.example:8443", pinned(), true);
    let second = rig.saved("https://media.example", everything(), true);
    let relaunched = relaunch_with_listed_url(&rig, second, "HTTPS://quasar.example:8443/");
    assert_eq!(relaunched.set_aside().len(), 1);
    (rig, first, second, relaunched)
}

/// #337 (4): once the person removes the entry that was shown, the set-aside one for that origin
/// is listed again as a normal entry at the next load, and nothing is said any more.
#[test]
fn set_aside_comes_back_when_the_shown_entry_is_removed() {
    let (rig, first, second, relaunched) = with_a_duplicate();
    relaunched.remove(first).unwrap();
    let again = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    assert_eq!(
        again.servers().iter().map(|s| s.id).collect::<Vec<_>>(),
        [second],
        "the set-aside entry did not come back"
    );
    assert!(again.set_aside().is_empty());
    assert_eq!(again.set_aside_notice(), None, "still said");
    assert_eq!(
        again.saved_at("https://quasar.example:8443").map(|s| s.id),
        Some(second)
    );
    for kind in ServerSecret::ALL {
        assert!(
            rig.item(second, kind),
            "{kind:?} of the returned entry lost"
        );
    }
}

/// #337 (4): the person can remove a set-aside entry: its vault items go, it leaves the file,
/// and the notice goes with it; the entry shown is untouched.
#[test]
fn set_aside_an_entry_set_aside_can_be_removed() {
    let (rig, first, second, relaunched) = with_a_duplicate();
    relaunched.remove(second).unwrap();
    assert!(relaunched.set_aside().is_empty());
    assert_eq!(relaunched.set_aside_notice(), None);
    assert_eq!(
        holds_anything(&rig.vault, second),
        [],
        "its vault items were orphaned"
    );
    let text = String::from_utf8(rig.store.bytes.lock().unwrap().clone().unwrap()).unwrap();
    assert!(
        !text.contains(&second.to_string()),
        "still in the file: {text}"
    );
    let again = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    assert_eq!(
        again.servers().iter().map(|s| s.id).collect::<Vec<_>>(),
        [first]
    );
    assert_eq!(again.set_aside_notice(), None);
    assert!(rig.item(first, ServerSecret::SessionToken));
    assert_eq!(relaunched.remove(second), Err(StorageError::UnknownServer));
}

// --- #337 (3): a token issued for a result that is discarded is revoked --------------------------

/// Every path on which an add's sign-in succeeded but the server is not added revokes the token
/// the server just issued (the fake control plane counts the player's sign-outs); a kept add
/// revokes nothing.
#[test]
fn revoke_an_add_that_is_not_kept_revokes_its_token() {
    // Listed by another add while the password was out (the late `AlreadySaved`).
    let rig = rig();
    let mut port = Meanwhile::during_sign_in(FakePort::new(), || {
        rig.saved("https://quasar.example", pinned(), false);
    });
    let outcome = rig.storage.add_after_sign_in(
        new_server("https://quasar.example", StoredTrust::default()),
        &mut port,
        credentials("again"),
        false,
        NOW,
    );
    assert!(
        matches!(outcome, Err(StorageError::AlreadySaved(_))),
        "{outcome:?}"
    );
    assert_eq!(port.inner.revokes, 1, "late AlreadySaved: token left live");

    // The vault refused the trust.
    let rig = super::tests::rig();
    rig.vault.refuse_set("pin");
    let mut port = FakePort::new();
    assert!(rig
        .storage
        .add_after_sign_in(
            new_server("https://quasar.example", pinned()),
            &mut port,
            credentials("pw"),
            false,
            NOW,
        )
        .is_err());
    assert_eq!(port.revokes, 1, "trust refused: token left live");

    // The list could not be written.
    let rig = super::tests::rig();
    *rig.store.refuse_write.lock().unwrap() = true;
    let mut port = FakePort::new();
    assert!(rig
        .storage
        .add_after_sign_in(
            new_server("https://quasar.example", pinned()),
            &mut port,
            credentials("pw"),
            false,
            NOW,
        )
        .is_err());
    assert_eq!(port.revokes, 1, "list not written: token left live");

    // Kept: nothing is revoked, and neither is a refused or unfinished sign-in (no token).
    let rig = super::tests::rig();
    let mut port = FakePort::new();
    rig.storage
        .add_after_sign_in(
            new_server("https://quasar.example", pinned()),
            &mut port,
            credentials("pw"),
            false,
            NOW,
        )
        .unwrap();
    assert_eq!(port.revokes, 0);
    let mut port = FakePort::new()
        .at("https://media.example")
        .signing_in(Attempt::Rejected);
    rig.storage
        .add_after_sign_in(
            new_server("https://media.example", pinned()),
            &mut port,
            credentials("pw"),
            false,
            NOW,
        )
        .unwrap();
    assert_eq!(port.revokes, 0);
}

/// A kept typed sign-in and a kept restore revoke nothing.
#[test]
fn revoke_a_kept_sign_in_or_restore_revokes_nothing() {
    let rig = rig();
    let id = rig.saved("https://quasar.example", pinned(), true);
    let mut port = player_minting("typed");
    rig.storage
        .sign_in(id, &mut port, credentials("pw"), true, NOW)
        .unwrap();
    assert_eq!(port.revokes, 0);
    let mut port = FakePort::new();
    port.refreshed = Some(token("refreshed", None));
    assert_eq!(rig.storage.restore(id, &mut port, NOW), Restored::WithToken);
    assert_eq!(port.revokes, 0);
    rig.vault
        .delete(VaultItem::Server(id, ServerSecret::SessionToken))
        .unwrap();
    let mut port = FakePort::new();
    assert_eq!(
        rig.storage.restore(id, &mut port, NOW),
        Restored::WithSavedPassword
    );
    assert_eq!(port.revokes, 0);
}

/// A fake control plane behind a real [`Player`]: answers the sign-in with a token and counts
/// the revokes (`POST /v1/auth/logout`). Anything else is "not found".
#[derive(Clone, Default)]
struct FakeControlPlane {
    logouts: Arc<Mutex<Vec<String>>>,
}

impl crate::control::HttpTransport for FakeControlPlane {
    fn execute(
        &self,
        request: crate::control::HttpRequest,
    ) -> Result<crate::control::HttpResponse, crate::control::ApiError> {
        let json = |status: u16, body: serde_json::Value| {
            crate::control::HttpResponse::new(status, serde_json::to_vec(&body).unwrap())
        };
        Ok(match request.path.as_str() {
            "/v1/auth/login" => json(
                200,
                serde_json::json!({
                    "access_token": "issued-token",
                    "token_type": "Bearer",
                    "expires_at": "2030-01-01T00:00:00Z",
                    "user": {
                        "id": "11111111-1111-4111-8111-111111111111",
                        "email": "alex@example.com",
                        "username": "alex",
                        "role": "user"
                    },
                    "min_client_version": "0.0.0",
                    "latest_client_version": "0.0.0"
                }),
            ),
            "/v1/auth/logout" => {
                let bearer = request
                    .headers
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
                    .map(|(_, value)| value.clone())
                    .unwrap_or_default();
                self.logouts.lock().unwrap().push(bearer);
                crate::control::HttpResponse::new(204, Vec::new())
            }
            _ => json(
                404,
                serde_json::json!({ "error": { "code": "not_found", "message": "x" } }),
            ),
        })
    }
    fn exchange(&self, request: crate::control::HttpRequest) -> crate::control::exchange::Exchange {
        crate::control::exchange::Exchange::from_executed(self.execute(request))
    }
}

impl crate::control::TransportBaseUrl for FakeControlPlane {
    fn transport_base_url(&self) -> String {
        "https://quasar.example".into()
    }
}

/// #337 (3), end to end through a real player: an add whose origin was listed by another add
/// while its password was out (the late `AlreadySaved`) revokes the token the server issued,
/// with that token.
#[test]
fn revoke_a_late_already_saved_revokes_the_issued_token_at_the_server() {
    struct Late<'a> {
        player: Player,
        meanwhile: Option<Box<dyn FnOnce() + 'a>>,
    }
    impl SignInPort for Late<'_> {
        fn server_origin(&self) -> Option<String> {
            self.player.server_origin()
        }
        fn has_device_key(&self) -> bool {
            SignInPort::has_device_key(&self.player)
        }
        fn restore(&mut self, token: &SessionToken) -> Attempt {
            SignInPort::restore(&mut self.player, token)
        }
        fn sign_in(&mut self, email: &str, password: &str) -> Attempt {
            let attempt = SignInPort::sign_in(&mut self.player, email, password);
            if let Some(meanwhile) = self.meanwhile.take() {
                meanwhile();
            }
            attempt
        }
        fn session_token(&self) -> Option<SessionToken> {
            SignInPort::session_token(&self.player)
        }
        fn revoke(&mut self) {
            SignInPort::revoke(&mut self.player);
        }
    }

    let control = FakeControlPlane::default();
    let player = crate::server_player::build_player(
        control.clone(),
        crate::server_player::PlayerSetup {
            server_url: "https://quasar.example".into(),
            device_key: Some("device-1".into()),
            trust: TrustPolicy::system_roots_only(),
            expect_shell_surface: true,
        },
        Box::new(crate::media_candidate::NoMediaEngine),
    );
    let rig = rig();
    let mut port = Late {
        player,
        meanwhile: Some(Box::new(|| {
            rig.saved("https://quasar.example", pinned(), false);
        })),
    };
    let outcome = rig.storage.add_after_sign_in(
        new_server("https://quasar.example", StoredTrust::default()),
        &mut port,
        credentials("pw"),
        false,
        NOW,
    );
    assert!(
        matches!(outcome, Err(StorageError::AlreadySaved(_))),
        "{outcome:?}"
    );
    assert_eq!(
        *control.logouts.lock().unwrap(),
        ["Bearer issued-token"],
        "the issued token was not revoked at the server"
    );
    assert_eq!(SignInPort::session_token(&port.player), None);
    // Revoking again does nothing: the player holds no token.
    port.revoke();
    assert_eq!(control.logouts.lock().unwrap().len(), 1);
}

// --- #337 (8): small invariants -----------------------------------------------------------------

/// A list of `listed` entries for distinct origins, as the next launch reads it.
fn launch_with_distinct(listed: usize) -> Rig {
    let rig = rig();
    let servers: Vec<SavedServer> = (0..listed)
        .map(|n| SavedServer {
            id: Uuid::from_u128(n as u128 + 1),
            name: format!("s{n}"),
            url: format!("https://s{n}.example"),
            last_used_unix_ms: None,
            signed_out: false,
        })
        .collect();
    *rig.store.bytes.lock().unwrap() = Some(
        serde_json::to_vec(&ListFile {
            version: LIST_VERSION,
            servers,
            set_aside: Vec::new(),
        })
        .unwrap(),
    );
    Rig {
        storage: Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store)),
        ..rig
    }
}

/// #337 (8): the add that would make a list the next launch refuses whole is refused, with a
/// plain message, before the password is posted; set-aside entries count. One below the cap is
/// still added.
#[test]
fn cap_an_add_at_the_cap_is_refused_before_the_password_is_posted() {
    let rig = launch_with_distinct(MAX_SERVERS);
    let mut port = FakePort::new().at("https://new.example");
    let outcome = rig.storage.add_after_sign_in(
        new_server("https://new.example", pinned()),
        &mut port,
        credentials("pw"),
        false,
        NOW,
    );
    assert_eq!(outcome, Err(StorageError::Full));
    assert!(port.passwords.is_empty(), "the password was posted");
    assert!(StorageError::Full.to_string().contains("Remove one"));
    let reopened = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    assert_eq!(
        reopened.servers().len(),
        MAX_SERVERS,
        "{:?}",
        reopened.load_problem()
    );

    // Set-aside entries count: one listed and the rest set aside for its origin.
    let rig = super::tests::rig();
    *rig.store.bytes.lock().unwrap() = Some(a_list_of(MAX_SERVERS, false));
    let full = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    assert_eq!(full.set_aside().len(), MAX_SERVERS - 1);
    assert_eq!(
        full.add_after_sign_in(
            new_server("https://new.example", pinned()),
            &mut FakePort::new().at("https://new.example"),
            credentials("pw"),
            false,
            NOW,
        ),
        Err(StorageError::Full)
    );

    // One below: added, and the next launch reads it.
    let rig = launch_with_distinct(MAX_SERVERS - 1);
    assert!(matches!(
        rig.storage.add_after_sign_in(
            new_server("https://new.example", pinned()),
            &mut FakePort::new().at("https://new.example"),
            credentials("pw"),
            false,
            NOW,
        ),
        Ok(SignedIn::Yes { .. })
    ));
    let reopened = Storage::open(Arc::clone(&rig.vault), Arc::clone(&rig.store));
    assert_eq!(reopened.load_problem(), None);
    assert_eq!(reopened.servers().len(), MAX_SERVERS);
}

/// #337 (8): moving a server onto an origin another entry has is refused, whatever the spelling,
/// and nothing of either server is deleted or moved. Its own origin, respelt, is still fine.
#[test]
fn same_origin_an_address_change_onto_another_entrys_origin_is_refused() {
    let rig = rig();
    let a = rig.saved("https://quasar.example:8443", pinned(), true);
    let b = rig.saved("https://media.example", everything(), true);
    assert_eq!(
        rig.storage
            .change_address(b, "HTTPS://Quasar.example:8443/"),
        Err(StorageError::AlreadySaved(a))
    );
    assert_eq!(rig.storage.server(b).unwrap().url, "https://media.example");
    for kind in ServerSecret::ALL {
        assert!(rig.item(b, kind), "{kind:?} of the moved server deleted");
        if kind != ServerSecret::LanHttpAcknowledgement {
            assert!(rig.item(a, kind), "{kind:?} of the other server deleted");
        }
    }
    assert!(rig
        .storage
        .change_address(a, "quasar.example:8443")
        .is_ok_and(|changed| !changed.secrets_cleared));
}
