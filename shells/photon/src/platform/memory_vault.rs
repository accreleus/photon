//! An in-memory secret vault, for a backend with no secure store of its own (the stub): secrets
//! live for the life of the process and nothing survives a restart, so a remembered password is
//! asked for again at the next launch.

use quasar_client_core::sync::Mutex;
use std::collections::HashMap;

use quasar_client_core::storage::{SecretVault, VaultError, VaultItem, VaultNaming};
use zeroize::Zeroizing;

/// Each item by (service, account).
type Items = HashMap<(String, String), Zeroizing<Vec<u8>>>;

/// Secrets kept in memory for the life of the process: nothing survives a restart.
pub struct MemoryVault {
    naming: VaultNaming,
    items: Mutex<Items>,
}

pub fn secure_vault(naming: VaultNaming) -> MemoryVault {
    MemoryVault {
        naming,
        items: Mutex::new(HashMap::new()),
    }
}

impl MemoryVault {
    fn key(&self, item: &VaultItem) -> (String, String) {
        (self.naming.service(item), item.account())
    }

    fn items(&self) -> std::sync::MutexGuard<'_, Items> {
        self.items
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl SecretVault for MemoryVault {
    fn get(&self, item: VaultItem) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
        Ok(self.items().get(&self.key(&item)).cloned())
    }

    fn set(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
        let key = self.key(&item);
        self.items().insert(key, Zeroizing::new(value.to_vec()));
        Ok(())
    }

    fn add(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
        let key = self.key(&item);
        self.items()
            .entry(key)
            .or_insert_with(|| Zeroizing::new(value.to_vec()));
        Ok(())
    }

    fn delete(&self, item: VaultItem) -> Result<(), VaultError> {
        let key = self.key(&item);
        self.items().remove(&key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quasar_client_core::storage::{BuildFlavor, ServerSecret, PHOTON_APP_ID};

    #[test]
    fn the_memory_vault_keeps_what_it_is_given_for_the_process() {
        let vault = secure_vault(VaultNaming::new(PHOTON_APP_ID, BuildFlavor::Development));
        let item = VaultItem::Server(uuid::Uuid::new_v4(), ServerSecret::SessionToken);
        assert_eq!(vault.get(item).unwrap(), None);
        vault.add(item, b"one").unwrap();
        vault.add(item, b"two").unwrap();
        assert_eq!(vault.get(item).unwrap().unwrap().as_slice(), b"one");
        vault.set(item, b"three").unwrap();
        assert_eq!(vault.get(item).unwrap().unwrap().as_slice(), b"three");
        vault.delete(item).unwrap();
        vault.delete(item).unwrap();
        assert_eq!(vault.get(item).unwrap(), None);
    }
}
