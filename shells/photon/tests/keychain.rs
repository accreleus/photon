//! The Keychain adapter against the real login keychain. Ignored by default: run explicitly, in a
//! debug build, with `cargo +1.100.0 test --locked --test keychain -- --ignored --test-threads=1`.
//!
//! The services are the test's own (`com.quasar.photon.gpui.keychain-test.<kind>.dev`), never the
//! app's: nothing the development app keeps is listed, read or deleted. Every item is deleted before
//! the test ends.
//! Every call runs with Keychain dialogs switched off, so an item that would need one fails
//! instead of prompting.

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]
// Debug builds only: so is the deletion that is tested here.
#![cfg(all(photon_macos, debug_assertions))]

use photon::storage::{
    data_protection_probe, forget_dev_keychain_of, KeychainVault, ERR_SEC_MISSING_ENTITLEMENT,
};
use quasar_client_core::storage::{
    BuildFlavor, SecretVault, ServerSecret, VaultItem, VaultNaming, PHOTON_APP_ID,
};
use uuid::Uuid;

/// The app this test pretends to be.
const APP_ID: &str = "com.quasar.photon.gpui.keychain-test";

fn dev() -> VaultNaming {
    VaultNaming::new(APP_ID, BuildFlavor::Development)
}

/// Not ignored: it asks no keychain. No service of the test's is one of the app's.
#[test]
fn the_tests_services_are_not_the_apps() {
    let app = VaultNaming::new(PHOTON_APP_ID, BuildFlavor::Development);
    let id = Uuid::new_v4();
    let items = ServerSecret::ALL.map(|kind| VaultItem::Server(id, kind));
    for item in items.into_iter().chain([VaultItem::DeviceKey]) {
        assert_ne!(dev().service(&item), app.service(&item));
    }
}

#[test]
#[ignore = "uses the login keychain (services of its own); run with --ignored"]
fn a_dev_item_is_created_read_replaced_and_deleted() {
    let vault = KeychainVault::new(dev());
    let id = Uuid::new_v4();
    for kind in ServerSecret::ALL {
        let item = VaultItem::Server(id, kind);
        let service = dev().service(&item);
        assert!(service.ends_with(".dev"), "{service}");
        eprintln!("keychain: {service} / {}", item.account());

        assert_eq!(vault.get(item).unwrap(), None, "nothing before");
        vault.set(item, b"first").unwrap();
        assert_eq!(
            vault.get(item).unwrap().as_deref().map(Vec::as_slice),
            Some(&b"first"[..])
        );
        // The second write takes the update path.
        vault.set(item, b"second").unwrap();
        assert_eq!(
            vault.get(item).unwrap().as_deref().map(Vec::as_slice),
            Some(&b"second"[..])
        );
        // "Add only if absent" leaves an existing item as it is.
        vault.add(item, b"third").unwrap();
        assert_eq!(
            vault.get(item).unwrap().as_deref().map(Vec::as_slice),
            Some(&b"second"[..])
        );
        vault.delete(item).unwrap();
        assert_eq!(vault.get(item).unwrap(), None, "gone after delete");
        // ... and creates a missing one.
        vault.add(item, b"added").unwrap();
        assert_eq!(
            vault.get(item).unwrap().as_deref().map(Vec::as_slice),
            Some(&b"added"[..])
        );
        vault.delete(item).unwrap();
        vault
            .delete(item)
            .expect("deleting a missing item succeeds");
    }
}

#[test]
#[ignore = "uses the login keychain (services of its own); run with --ignored"]
fn the_data_protection_keychain_refuses_an_unsigned_binary() {
    let status = data_protection_probe(dev());
    eprintln!("keychain: data-protection add returned OSStatus {status}");
    assert_eq!(
        status, ERR_SEC_MISSING_ENTITLEMENT,
        "the data-protection keychain needs a keychain-access-groups entitlement"
    );
}

/// `--forget-dev-keychain`'s work, for the test's own app: every `.dev` item goes, whatever its
/// account, and only `.dev` services are named.
#[test]
#[ignore = "uses the login keychain (services of its own); run with --ignored"]
fn forgetting_the_dev_keychain_deletes_every_dev_item() {
    let vault = KeychainVault::new(dev());
    let ids = [Uuid::new_v4(), Uuid::new_v4()];
    for id in ids {
        for kind in ServerSecret::ALL {
            vault
                .set(VaultItem::Server(id, kind), b"to forget")
                .unwrap();
        }
    }
    let report = forget_dev_keychain_of(APP_ID);
    eprintln!("keychain: {report:?}");
    let ours: Vec<String> = ids.iter().map(|id| id.hyphenated().to_string()).collect();
    for entry in &report {
        let item = entry.as_ref().expect("every .dev service can be listed");
        assert!(item.service.starts_with(APP_ID), "{}", item.service);
        assert!(item.service.ends_with(".dev"), "{}", item.service);
        match &item.outcome {
            Ok(()) => {}
            // An item an earlier build created: this one may not delete it (no dialog).
            Err(error) => {
                assert!(error.0.contains("-25244"), "{}: {error}", item.service);
                assert!(!ours.contains(&item.account), "ours was kept: {item:?}");
            }
        }
    }
    for id in ids {
        for kind in ServerSecret::ALL {
            assert_eq!(
                vault.get(VaultItem::Server(id, kind)).unwrap(),
                None,
                "{kind:?}"
            );
        }
    }
}
