//! Android's secure storage, less the cryptography: `core::storage`'s secret vault as one sealed
//! file per item, each encrypted by a key that never leaves the Android Keystore. The twin of the
//! Apple backends' `platform::keychain`. Nothing here is Android's own (the Keystore is behind
//! [`Keystore`], which the host implements), so it is compiled for any target's tests too. The
//! design, and what it does not protect against, is in `docs/security/android-secret-storage.md`.
//!
//! - **Items.** One file per item in the vault's directory, named `<kind>.<account>`
//!   (`token.<server id>`, `device-key.device_key`): the names say which secrets exist, as the
//!   Keychain's attributes do, and never what they hold. Pins and the plain-HTTP acknowledgement are
//!   items like the rest, as on every other platform.
//! - **A file** is a version byte, then what the Keystore answered: a 12-byte IV it chose, the
//!   ciphertext and the 16-byte GCM tag. The version and the item's full name (service and account,
//!   as the Keychain's) are the associated data, so a file moved to another name, or another
//!   build's, does not open.
//! - **Not there** (`None`: the person signs in again, a server whose pin it was is refused): no
//!   file, a file that is not one of ours, one whose tag does not match, or a lost key.
//!   [`KeystoreVault`] never deletes such a file on a read; the next write replaces it.
//! - **An error**: anything else, a Keystore that cannot answer now included. Core then neither makes
//!   a second device key nor forgets a sign-in, and nothing on disk is touched.
//! - **No fallback.** Without a Keystore, or a directory of the app's own, every read and write is
//!   refused. A secret is never written unsealed.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};

use quasar_client_core::storage::{SecretVault, VaultError, VaultItem, VaultNaming};
use quasar_client_core::sync::Mutex;
use zeroize::Zeroizing;

/// The Android Keystore, as the host reaches it: AES-256-GCM under a key named `alias` that no
/// process can export, this one included. An error is a Keystore that failed to answer: it leaves
/// every key as it was, and its text, a reason for the log and the screen, never repeats what the
/// call was given.
pub trait Keystore: Send + Sync {
    /// `secret` encrypted under `alias`'s key with `aad` bound to it: IV, ciphertext and tag. Never
    /// makes a key.
    fn seal(&self, alias: &str, aad: &[u8], secret: &[u8]) -> Result<Look<Vec<u8>>, String>;

    /// What [`Keystore::seal`] was given; `None` when `sealed` was not made by this key for this
    /// `aad`.
    fn open(
        &self,
        alias: &str,
        aad: &[u8],
        sealed: &[u8],
    ) -> Result<Look<Option<Zeroizing<Vec<u8>>>>, String>;

    /// Make `alias`'s key, in place of any there: what the old one sealed is then gone.
    fn create(&self, alias: &str) -> Result<(), String>;

    /// Whether [`Look::Absent`] is proof that there is no key. Not before Android 12, whose Keystore
    /// says the same when it cannot be reached.
    fn absence_is_proof(&self) -> bool;
}

/// What came of using a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look<T> {
    /// It is there, and this is its answer.
    Found(T),
    /// No key has that name, or so the Keystore says ([`Keystore::absence_is_proof`]).
    Absent,
    /// There was one and it can never be used again. What was left of it has been removed.
    Lost,
}

// --- when there is no key -------------------------------------------------------------------------

/// Use the key through `look`; `None` when it is certain that there is none to use. The caller takes
/// `None` for "not stored", and makes a new key in place of whatever has the name, so a Keystore that
/// is out for a moment must never come out as `None`. Where absence is no proof, the Keystore first
/// has to work for a key of its own ([`prove_working`]), and the real one is then looked for again.
///
/// That narrows the gap and does not close it, and no public call can: the Keystore may fail between
/// the probe and the second look, and Android 11 also says "absent" when it cannot read that one key's
/// file while others work. Either would still be taken for "none".
fn with_key<T>(
    keystore: &dyn Keystore,
    naming: &VaultNaming,
    look: impl Fn() -> Result<Look<T>, String>,
) -> Result<Option<T>, String> {
    match look()? {
        Look::Found(answer) => return Ok(Some(answer)),
        Look::Lost => return Ok(None),
        Look::Absent if keystore.absence_is_proof() => return Ok(None),
        Look::Absent => {}
    }
    prove_working(keystore, &probe_alias(naming))?;
    Ok(match look()? {
        Look::Found(answer) => Some(answer),
        Look::Absent | Look::Lost => None,
    })
}

/// That the Keystore can find a key and use it now: `probe`'s, which seals nothing that is kept and
/// is made if it is not there.
fn prove_working(keystore: &dyn Keystore, probe: &str) -> Result<(), String> {
    let seal = || keystore.seal(probe, b"photon-probe", b"probe");
    if let Look::Found(_) = seal()? {
        return Ok(());
    }
    keystore.create(probe)?;
    match seal()? {
        Look::Found(_) => Ok(()),
        Look::Absent | Look::Lost => Err("the Keystore does not find a key it made".to_owned()),
    }
}

/// Seal `secret`, making the key if it is certain that there is none.
fn seal(
    keystore: &dyn Keystore,
    naming: &VaultNaming,
    aad: &[u8],
    secret: &[u8],
) -> Result<Vec<u8>, String> {
    let alias = key_alias(naming);
    let look = || keystore.seal(&alias, aad, secret);
    if let Some(sealed) = with_key(keystore, naming, look)? {
        return Ok(sealed);
    }
    keystore.create(&alias)?;
    match look()? {
        Look::Found(sealed) => Ok(sealed),
        Look::Absent | Look::Lost => Err("the Keystore does not find the key it made".to_owned()),
    }
}

// --- the file format ------------------------------------------------------------------------------

/// The first byte of every file: what follows it, and what is bound to it.
const VERSION: u8 = 1;
const IV_BYTES: usize = 12;
const TAG_BYTES: usize = 16;
/// The largest secret taken. Core's are under 1 KB, but for a token as long as the server makes it.
const MAX_SECRET_BYTES: usize = 64 * 1024;
const MAX_FILE_BYTES: usize = 1 + IV_BYTES + MAX_SECRET_BYTES + TAG_BYTES;

/// The file that holds `sealed`.
fn encode(sealed: &[u8]) -> Vec<u8> {
    let mut file = Vec::with_capacity(1 + sealed.len());
    file.push(VERSION);
    file.extend_from_slice(sealed);
    file
}

/// What [`encode`] was given; `None` when `file` cannot be one of ours.
fn decode(file: &[u8]) -> Option<&[u8]> {
    let (version, sealed) = file.split_first()?;
    let length = IV_BYTES + TAG_BYTES..MAX_FILE_BYTES;
    (*version == VERSION && length.contains(&sealed.len())).then_some(sealed)
}

/// What an item's ciphertext is bound to: the format, and the item's service (which names the app,
/// the kind and the build) and account. No part can hold a NUL, so no two items share one.
fn associated_data(naming: &VaultNaming, item: &VaultItem) -> Vec<u8> {
    let mut aad = b"photon-vault\0".to_vec();
    aad.push(VERSION);
    aad.extend_from_slice(naming.service(item).as_bytes());
    aad.push(0);
    aad.extend_from_slice(item.account().as_bytes());
    aad
}

/// The Keystore key's name: one key for a build's whole vault.
fn key_alias(naming: &VaultNaming) -> String {
    format!("{}.vault", naming.data_directory())
}

/// The name of a key that only ever proves the Keystore works ([`prove_working`]).
fn probe_alias(naming: &VaultNaming) -> String {
    format!("{}.probe", key_alias(naming))
}

fn file_name(item: &VaultItem) -> String {
    format!("{}.{}", item.kind_name(), item.account())
}

// --- the vault ------------------------------------------------------------------------------------

/// Serialises every call, whichever vault makes it, as `keychain::KEYCHAIN` does: "add only if
/// absent" is a read then a write, and two first uses at once would each make the key.
static VAULT: Mutex<()> = Mutex::new(());

/// This build's vault: sealed files in one directory.
pub struct KeystoreVault {
    naming: VaultNaming,
    /// The vault's own directory; `None` when the host named no directory of the app's.
    directory: Option<PathBuf>,
    /// `None` when the host has no Keystore.
    keystore: Option<Arc<dyn Keystore>>,
}

impl KeystoreVault {
    /// The vault under `no_backup` (`Context.getNoBackupFilesDir()`), sealed by `keystore`.
    pub fn new(
        naming: VaultNaming,
        no_backup: Option<&Path>,
        keystore: Option<Arc<dyn Keystore>>,
    ) -> Self {
        KeystoreVault {
            naming,
            directory: no_backup.map(|parent| parent.join(naming.data_directory())),
            keystore,
        }
    }

    /// Why nothing can be kept, when nothing can.
    pub fn refusal(&self) -> Option<&'static str> {
        if self.keystore.is_none() {
            Some("the Android Keystore cannot be used")
        } else if self.directory.is_none() {
            Some("the host named no directory for them")
        } else {
            None
        }
    }

    fn directory(&self) -> Result<&Path, VaultError> {
        self.directory
            .as_deref()
            .ok_or_else(|| VaultError(self.refusal().unwrap_or_default().to_owned()))
    }

    fn keystore(&self) -> Result<&dyn Keystore, VaultError> {
        self.keystore
            .as_deref()
            .ok_or_else(|| VaultError(self.refusal().unwrap_or_default().to_owned()))
    }

    /// The item's file, and the name its next contents are written under first. One name per item,
    /// not a random one: a write cut short leaves nothing a delete would miss.
    fn paths(&self, item: &VaultItem) -> Result<(PathBuf, PathBuf), VaultError> {
        let (directory, name) = (self.directory()?, file_name(item));
        Ok((
            directory.join(&name),
            directory.join(format!(".{name}.tmp")),
        ))
    }

    fn read(&self, item: &VaultItem) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
        let keystore = self.keystore()?;
        let (path, _) = self.paths(item)?;
        let Some(file) = read_file(&path).map_err(|error| failure("read", item, error))? else {
            return Ok(None);
        };
        let opened = match decode(&file) {
            Some(sealed) => {
                let (alias, aad) = (key_alias(&self.naming), associated_data(&self.naming, item));
                with_key(keystore, &self.naming, || {
                    keystore.open(&alias, &aad, sealed)
                })
                .map_err(|error| failure("open", item, error))?
                .flatten()
            }
            None => None,
        };
        if opened.is_none() {
            crate::log_line!(
                "photon: the stored {} can no longer be opened; treated as not stored",
                item.kind_name()
            );
        }
        Ok(opened)
    }

    fn write(&self, item: &VaultItem, value: &[u8]) -> Result<(), VaultError> {
        let keystore = self.keystore()?;
        let (path, temporary) = self.paths(item)?;
        if value.len() > MAX_SECRET_BYTES {
            return Err(failure("store", item, "it is too long"));
        }
        let aad = associated_data(&self.naming, item);
        let sealed = seal(keystore, &self.naming, &aad, value)
            .map_err(|error| failure("seal", item, error))?;
        replace_file(self.directory()?, &path, &temporary, &encode(&sealed))
            .map_err(|error| failure("store", item, error))
    }
}

fn failure(operation: &str, item: &VaultItem, reason: impl std::fmt::Display) -> VaultError {
    VaultError(format!("{operation} the {}: {reason}", item.kind_name()))
}

/// The file's bytes, at most one more than a file of ours can have; `None` when there is no file.
fn read_file(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let file = match crate::platform::fs::open_list(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// Put `bytes` at `path` whole or not at all: a new private file, synced, renamed over it.
fn replace_file(
    directory: &Path,
    path: &Path,
    temporary: &Path,
    bytes: &[u8],
) -> std::io::Result<()> {
    crate::platform::fs::create_private_dir(directory)?;
    remove_file(temporary)?;
    let written = crate::platform::fs::create_new_private(temporary).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(temporary, path)
    });
    if written.is_err() {
        let _ = remove_file(temporary);
    }
    written?;
    sync_directory(directory);
    Ok(())
}

/// Remove `path`; one that is not there is removed already.
fn remove_file(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Best effort: the rename or the delete has happened either way.
fn sync_directory(directory: &Path) {
    if let Ok(directory) = std::fs::File::open(directory) {
        let _ = directory.sync_all();
    }
}

impl SecretVault for KeystoreVault {
    fn get(&self, item: VaultItem) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
        let _guard = VAULT.lock().unwrap_or_else(PoisonError::into_inner);
        self.read(&item)
    }

    fn set(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
        let _guard = VAULT.lock().unwrap_or_else(PoisonError::into_inner);
        self.write(&item, value)
    }

    /// An item that can no longer be opened is no item: it is replaced. Left there, no device key
    /// could ever be stored again.
    fn add(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
        let _guard = VAULT.lock().unwrap_or_else(PoisonError::into_inner);
        match self.read(&item)? {
            Some(_) => Ok(()),
            None => self.write(&item, value),
        }
    }

    /// Needs no key, so a sign-out deletes even when the Keystore cannot be used.
    fn delete(&self, item: VaultItem) -> Result<(), VaultError> {
        let _guard = VAULT.lock().unwrap_or_else(PoisonError::into_inner);
        let (path, temporary) = self.paths(&item)?;
        remove_file(&path)
            .and_then(|()| remove_file(&temporary))
            .map_err(|error| failure("delete", &item, error))?;
        sync_directory(self.directory()?);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quasar_client_core::storage::{
        BuildFlavor, ListStore, ServerSecret, Storage, StoreError, PHOTON_APP_ID,
    };
    use std::collections::HashMap;
    use std::hash::{DefaultHasher, Hash as _, Hasher as _};
    use uuid::Uuid;

    const DEV: VaultNaming = VaultNaming::new(PHOTON_APP_ID, BuildFlavor::Development);
    const RELEASE: VaultNaming = VaultNaming::new(PHOTON_APP_ID, BuildFlavor::Release);
    const SECRET: &[u8] = b"correct horse battery staple";

    /// The Keystore's behaviour, and no security at all: bytes are flipped with the IV's first byte,
    /// and the "tag" is a hash over the key, the associated data and the rest.
    #[derive(Default)]
    struct FakeKeystore(Mutex<Keys>);

    #[derive(Default)]
    struct Keys {
        keys: HashMap<String, u64>,
        made: u64,
        sealed: u64,
        /// The key is there and can never be used again (`ERROR_KEY_CORRUPTED`).
        corrupted: bool,
        /// It cannot answer now, and says so (`KeyStoreException`).
        down: bool,
        /// Before Android 12: "no key" is also what it says when it cannot be reached.
        old: bool,
        /// It cannot be reached, for this many more looks.
        unreachable: u32,
        /// No key can be made.
        makes_none: bool,
    }

    impl Keys {
        fn look(&mut self, alias: &str) -> Result<Look<u64>, String> {
            if self.down {
                return Err("java.security.KeyStoreException".to_owned());
            }
            if self.unreachable > 0 {
                self.unreachable -= 1;
                return Ok(Look::Absent);
            }
            if std::mem::take(&mut self.corrupted) {
                self.keys.remove(alias);
                return Ok(Look::Lost);
            }
            Ok(self
                .keys
                .get(alias)
                .copied()
                .map_or(Look::Absent, Look::Found))
        }
    }

    fn tag(key: u64, aad: &[u8], body: &[u8]) -> [u8; TAG_BYTES] {
        let mut hasher = DefaultHasher::new();
        (key, aad, body).hash(&mut hasher);
        let half = hasher.finish().to_be_bytes();
        let mut tag = [0; TAG_BYTES];
        tag[..8].copy_from_slice(&half);
        tag[8..].copy_from_slice(&half);
        tag
    }

    impl Keystore for FakeKeystore {
        fn seal(&self, alias: &str, aad: &[u8], secret: &[u8]) -> Result<Look<Vec<u8>>, String> {
            let mut state = self.0.lock().unwrap();
            let key = match state.look(alias)? {
                Look::Found(key) => key,
                Look::Absent => return Ok(Look::Absent),
                Look::Lost => return Ok(Look::Lost),
            };
            state.sealed += 1;
            let mut body = vec![state.sealed as u8 | 0x80; IV_BYTES];
            let flip = body[0];
            body.extend(secret.iter().map(|byte| byte ^ flip));
            let tag = tag(key, aad, &body);
            body.extend_from_slice(&tag);
            Ok(Look::Found(body))
        }

        fn open(
            &self,
            alias: &str,
            aad: &[u8],
            sealed: &[u8],
        ) -> Result<Look<Option<Zeroizing<Vec<u8>>>>, String> {
            let key = match self.0.lock().unwrap().look(alias)? {
                Look::Found(key) => key,
                Look::Absent => return Ok(Look::Absent),
                Look::Lost => return Ok(Look::Lost),
            };
            let (body, stored) = sealed.split_at(sealed.len() - TAG_BYTES);
            Ok(Look::Found((tag(key, aad, body) == stored).then(|| {
                let (iv, text) = body.split_at(IV_BYTES);
                Zeroizing::new(text.iter().map(|byte| byte ^ iv[0]).collect())
            })))
        }

        fn create(&self, alias: &str) -> Result<(), String> {
            let mut state = self.0.lock().unwrap();
            if state.down || state.makes_none {
                return Err("java.security.ProviderException".to_owned());
            }
            state.made += 1;
            let key = state.made;
            state.keys.insert(alias.to_owned(), key);
            Ok(())
        }

        fn absence_is_proof(&self) -> bool {
            !self.0.lock().unwrap().old
        }
    }

    struct Rig {
        parent: PathBuf,
        keystore: Arc<FakeKeystore>,
    }

    impl Rig {
        fn new() -> Self {
            let parent = std::env::temp_dir().join(format!("photon-avault-{}", Uuid::new_v4()));
            std::fs::create_dir_all(&parent).unwrap();
            Rig {
                parent,
                keystore: Arc::default(),
            }
        }

        /// A vault as a newly started app makes it.
        fn vault(&self, naming: VaultNaming) -> KeystoreVault {
            KeystoreVault::new(naming, Some(&self.parent), Some(self.keystore.clone()))
        }

        fn path(&self, naming: VaultNaming, item: &VaultItem) -> PathBuf {
            self.parent
                .join(naming.data_directory())
                .join(file_name(item))
        }

        fn files(&self) -> Vec<String> {
            let mut files: Vec<_> = std::fs::read_dir(self.parent.join(DEV.data_directory()))
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            files.sort();
            files
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.parent);
        }
    }

    fn server(kind: ServerSecret) -> VaultItem {
        VaultItem::Server(Uuid::from_u128(7), kind)
    }

    fn held(vault: &KeystoreVault, item: VaultItem) -> Option<Vec<u8>> {
        vault.get(item).unwrap().map(|value| value.to_vec())
    }

    // --- the format and the names ---

    #[test]
    fn a_file_is_a_version_byte_then_what_the_keystore_answered() {
        let sealed: Vec<u8> = (0..40).collect();
        let file = encode(&sealed);
        assert_eq!(file[0], 1);
        assert_eq!(&file[1..], sealed);
        assert_eq!(decode(&file), Some(&sealed[..]));
    }

    #[test]
    fn a_file_that_cannot_be_ours_is_not_decoded() {
        let shortest = encode(&[0; IV_BYTES + TAG_BYTES]);
        assert!(decode(&shortest).is_some(), "an empty secret's");
        assert_eq!(decode(&[]), None);
        assert_eq!(decode(&[VERSION]), None);
        assert_eq!(decode(&shortest[..shortest.len() - 1]), None, "cut short");
        let mut other = shortest;
        other[0] = VERSION + 1;
        assert_eq!(decode(&other), None, "another version's");
        assert!(decode(&vec![VERSION; MAX_FILE_BYTES]).is_some());
        assert_eq!(decode(&vec![VERSION; MAX_FILE_BYTES + 1]), None, "too long");
    }

    #[test]
    fn the_associated_data_names_the_format_and_the_item() {
        assert_eq!(
            associated_data(&DEV, &VaultItem::DeviceKey),
            b"photon-vault\0\x01com.quasar.photon.gpui.device-key.dev\0device_key"
        );
        let mut seen = std::collections::BTreeSet::new();
        for naming in [DEV, RELEASE] {
            assert!(seen.insert(associated_data(&naming, &VaultItem::DeviceKey)));
            for id in [7, 8] {
                for kind in ServerSecret::ALL {
                    let item = VaultItem::Server(Uuid::from_u128(id), kind);
                    assert!(seen.insert(associated_data(&naming, &item)), "{item:?}");
                }
            }
        }
    }

    #[test]
    fn a_debug_build_shares_no_key_and_no_directory_with_a_release() {
        assert_eq!(key_alias(&DEV), "com.quasar.photon.gpui.dev.vault");
        assert_eq!(key_alias(&RELEASE), "com.quasar.photon.gpui.vault");
        let rig = Rig::new();
        let item = server(ServerSecret::SessionToken);
        rig.vault(DEV).set(item, SECRET).unwrap();
        assert_eq!(held(&rig.vault(RELEASE), item), None);
        assert_ne!(rig.path(DEV, &item), rig.path(RELEASE, &item));
    }

    // --- the vault ---

    #[test]
    fn every_kind_of_item_outlives_the_app() {
        let rig = Rig::new();
        let items: Vec<_> = std::iter::once(VaultItem::DeviceKey)
            .chain(ServerSecret::ALL.into_iter().map(server))
            .collect();
        for (at, item) in items.iter().enumerate() {
            assert_eq!(held(&rig.vault(DEV), *item), None);
            rig.vault(DEV).set(*item, &[at as u8; 9]).unwrap();
        }
        for (at, item) in items.iter().enumerate() {
            assert_eq!(held(&rig.vault(DEV), *item), Some(vec![at as u8; 9]));
        }
        assert_eq!(rig.keystore.0.lock().unwrap().made, 1, "one key for all");
    }

    #[test]
    fn set_replaces_add_does_not_and_delete_forgets() {
        let rig = Rig::new();
        let vault = rig.vault(DEV);
        let item = server(ServerSecret::SavedPassword);
        vault.add(item, b"one").unwrap();
        vault.add(item, b"two").unwrap();
        assert_eq!(held(&vault, item), Some(b"one".to_vec()));
        vault.set(item, b"").unwrap();
        assert_eq!(held(&vault, item), Some(Vec::new()), "empty is a value");
        vault.set(item, SECRET).unwrap();
        assert_eq!(held(&vault, item), Some(SECRET.to_vec()));
        vault.delete(item).unwrap();
        vault.delete(item).unwrap();
        assert_eq!(held(&vault, item), None);
        assert!(rig.files().is_empty());
    }

    #[test]
    fn the_file_is_private_and_holds_no_plaintext() {
        let rig = Rig::new();
        let item = server(ServerSecret::SavedPassword);
        rig.vault(DEV).set(item, SECRET).unwrap();
        let path = rig.path(DEV, &item);
        let file = std::fs::read(&path).unwrap();
        assert_eq!(file.len(), 1 + IV_BYTES + SECRET.len() + TAG_BYTES);
        for word in SECRET.split(|byte| *byte == b' ') {
            assert!(!file.windows(word.len()).any(|bytes| bytes == word));
        }
        assert_eq!(rig.files(), [file_name(&item)], "no temporary file is left");
        // The stub's plain `std::fs` sets no modes.
        #[cfg(not(photon_stub))]
        for (path, mode) in [(path.parent().unwrap(), 0o700), (&*path, 0o600)] {
            use std::os::unix::fs::PermissionsExt as _;
            let found = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(found, mode, "{}", path.display());
        }
    }

    #[test]
    fn a_file_under_another_items_name_does_not_open() {
        let rig = Rig::new();
        let vault = rig.vault(DEV);
        let token = server(ServerSecret::SessionToken);
        vault.set(token, SECRET).unwrap();
        for other in [
            server(ServerSecret::SavedPassword),
            VaultItem::Server(Uuid::from_u128(8), ServerSecret::SessionToken),
            VaultItem::DeviceKey,
        ] {
            std::fs::copy(rig.path(DEV, &token), rig.path(DEV, &other)).unwrap();
            assert_eq!(held(&vault, other), None, "{other:?}");
        }
        assert_eq!(held(&vault, token), Some(SECRET.to_vec()));
    }

    #[test]
    fn a_damaged_file_is_no_item_and_is_replaced() {
        let rig = Rig::new();
        let vault = rig.vault(DEV);
        let item = server(ServerSecret::SessionToken);
        vault.set(item, SECRET).unwrap();
        let path = rig.path(DEV, &item);
        let whole = std::fs::read(&path).unwrap();
        // Every byte is covered: the version, the IV, the ciphertext, the tag.
        let mut damaged: Vec<Vec<u8>> = (0..whole.len())
            .map(|at| {
                let mut file = whole.clone();
                file[at] ^= 1;
                file
            })
            .collect();
        damaged.extend([
            Vec::new(),
            whole[..whole.len() / 2].to_vec(),
            SECRET.to_vec(),
            vec![VERSION; MAX_FILE_BYTES + 1],
        ]);
        for file in damaged {
            std::fs::write(&path, &file).unwrap();
            assert_eq!(held(&vault, item), None);
            assert_eq!(
                std::fs::read(&path).unwrap(),
                file,
                "a read changes nothing"
            );
            vault.add(item, SECRET).unwrap();
            assert_eq!(held(&vault, item), Some(SECRET.to_vec()));
        }
    }

    #[test]
    fn a_write_cut_short_neither_stops_the_next_nor_outlives_a_delete() {
        let rig = Rig::new();
        let vault = rig.vault(DEV);
        let item = server(ServerSecret::SessionToken);
        vault.set(item, b"old").unwrap();
        let temporary = vault.paths(&item).unwrap().1;
        std::fs::write(&temporary, b"half").unwrap();
        assert_eq!(held(&vault, item), Some(b"old".to_vec()));
        vault.set(item, SECRET).unwrap();
        assert_eq!(held(&vault, item), Some(SECRET.to_vec()));
        std::fs::write(&temporary, b"half").unwrap();
        vault.delete(item).unwrap();
        assert!(rig.files().is_empty());
    }

    #[test]
    fn a_keystore_that_cannot_answer_is_an_error_and_nothing_changes() {
        let rig = Rig::new();
        let vault = rig.vault(DEV);
        let item = server(ServerSecret::SessionToken);
        vault.set(item, SECRET).unwrap();
        rig.keystore.0.lock().unwrap().down = true;
        for error in [
            vault.get(item).unwrap_err(),
            vault.set(item, b"hunter22").unwrap_err(),
            vault.add(item, b"hunter22").unwrap_err(),
            vault.add(VaultItem::DeviceKey, b"hunter22").unwrap_err(),
        ] {
            assert!(error.0.contains("KeyStoreException"), "{error}");
            assert!(!error.0.contains("hunter22"), "{error}");
        }
        assert_eq!(rig.files(), [file_name(&item)]);
        rig.keystore.0.lock().unwrap().down = false;
        assert_eq!(held(&vault, item), Some(SECRET.to_vec()));
        // Signing out does not wait for the Keystore.
        rig.keystore.0.lock().unwrap().down = true;
        vault.delete(item).unwrap();
        assert!(rig.files().is_empty());
    }

    /// Every item's file, by name.
    fn contents(rig: &Rig) -> Vec<(String, Vec<u8>)> {
        let directory = rig.parent.join(DEV.data_directory());
        rig.files()
            .into_iter()
            .map(|name| {
                let bytes = std::fs::read(directory.join(&name)).unwrap();
                (name, bytes)
            })
            .collect()
    }

    #[test]
    fn a_key_found_lost_on_a_read_is_no_item_and_the_next_write_starts_again() {
        let rig = Rig::new();
        let vault = rig.vault(DEV);
        let (token, pin) = (
            server(ServerSecret::SessionToken),
            server(ServerSecret::CertificatePin),
        );
        vault.set(token, b"old token").unwrap();
        vault.set(pin, b"old pin").unwrap();
        let before = contents(&rig);

        rig.keystore.0.lock().unwrap().corrupted = true;
        assert_eq!(held(&vault, token), None);
        assert_eq!(held(&vault, pin), None);
        assert_eq!(contents(&rig), before, "a read deletes nothing");

        vault.set(token, SECRET).unwrap();
        assert_eq!(held(&rig.vault(DEV), token), Some(SECRET.to_vec()));
        assert_eq!(held(&vault, pin), None, "sealed by the lost key");
        assert_eq!(rig.keystore.0.lock().unwrap().made, 2);
    }

    #[test]
    fn a_key_found_lost_on_a_write_is_replaced_and_the_write_is_kept() {
        let rig = Rig::new();
        let vault = rig.vault(DEV);
        let (token, pin) = (
            server(ServerSecret::SessionToken),
            server(ServerSecret::CertificatePin),
        );
        vault.set(token, b"old token").unwrap();
        vault.set(pin, b"old pin").unwrap();

        rig.keystore.0.lock().unwrap().corrupted = true;
        vault.set(token, SECRET).unwrap();
        assert_eq!(held(&rig.vault(DEV), token), Some(SECRET.to_vec()));
        assert_eq!(held(&vault, pin), None, "sealed by the lost key");
        vault.add(pin, b"new pin").unwrap();
        assert_eq!(held(&vault, pin), Some(b"new pin".to_vec()));
        assert_eq!(rig.keystore.0.lock().unwrap().made, 2, "one new key");
    }

    #[test]
    fn a_passing_error_deletes_and_replaces_no_file_and_no_key() {
        let rig = Rig::new();
        let vault = rig.vault(DEV);
        let items = [VaultItem::DeviceKey, server(ServerSecret::SessionToken)];
        for item in items {
            vault.set(item, SECRET).unwrap();
        }
        let before = contents(&rig);
        rig.keystore.0.lock().unwrap().down = true;
        for item in items {
            assert!(vault.get(item).is_err());
            assert!(vault.add(item, b"other").is_err());
            assert!(vault.set(item, b"other").is_err());
        }
        assert_eq!(contents(&rig), before);
        rig.keystore.0.lock().unwrap().down = false;
        for item in items {
            assert_eq!(held(&rig.vault(DEV), item), Some(SECRET.to_vec()));
        }
        assert_eq!(rig.keystore.0.lock().unwrap().made, 1);
    }

    // --- before Android 12, where "no key" may be a Keystore that is out ---

    /// A vault on such a device with a token in it, its files and its key's number.
    fn old_device() -> (Rig, VaultItem, u64) {
        let rig = Rig::new();
        let token = server(ServerSecret::SessionToken);
        rig.keystore.0.lock().unwrap().old = true;
        rig.vault(DEV).set(token, SECRET).unwrap();
        let key = rig.keystore.0.lock().unwrap().keys[&key_alias(&DEV)];
        (rig, token, key)
    }

    #[test]
    fn a_keystore_that_cannot_prove_it_works_is_an_error_and_makes_and_loses_nothing() {
        let (rig, token, key) = old_device();
        let vault = rig.vault(DEV);
        let before = contents(&rig);
        // Out for good, as far as this call can tell; and with it, whether or not a key can be made.
        for makes_none in [true, false] {
            for attempt in [
                (|vault, item| vault.get(item).is_err()) as fn(&KeystoreVault, VaultItem) -> bool,
                |vault, item| vault.set(item, b"other").is_err(),
                |vault, item| vault.add(item, b"other").is_err(),
            ] {
                {
                    let mut state = rig.keystore.0.lock().unwrap();
                    state.unreachable = 100;
                    state.makes_none = makes_none;
                }
                assert!(attempt(&vault, token), "makes_none: {makes_none}");
                let state = rig.keystore.0.lock().unwrap();
                assert_eq!(state.keys[&key_alias(&DEV)], key, "the key was replaced");
            }
        }
        assert_eq!(contents(&rig), before);
        {
            let mut state = rig.keystore.0.lock().unwrap();
            state.unreachable = 0;
            state.makes_none = false;
        }
        assert_eq!(held(&vault, token), Some(SECRET.to_vec()), "it is back");
    }

    #[test]
    fn a_key_that_was_only_out_of_reach_is_used_when_it_is_seen_again() {
        let (rig, token, key) = old_device();
        let vault = rig.vault(DEV);
        rig.keystore.0.lock().unwrap().unreachable = 1;
        assert_eq!(held(&vault, token), Some(SECRET.to_vec()));
        rig.keystore.0.lock().unwrap().unreachable = 1;
        vault.set(VaultItem::DeviceKey, b"device").unwrap();
        assert_eq!(rig.keystore.0.lock().unwrap().keys[&key_alias(&DEV)], key);
        assert_eq!(held(&vault, token), Some(SECRET.to_vec()));
        assert_eq!(held(&vault, VaultItem::DeviceKey), Some(b"device".to_vec()));
    }

    #[test]
    fn a_key_still_absent_from_a_working_keystore_is_absent() {
        let (rig, token, key) = old_device();
        let vault = rig.vault(DEV);
        let before = contents(&rig);
        rig.keystore.0.lock().unwrap().keys.clear();
        assert_eq!(held(&vault, token), None);
        assert_eq!(contents(&rig), before, "a read deletes nothing");
        {
            let state = rig.keystore.0.lock().unwrap();
            assert!(
                !state.keys.contains_key(&key_alias(&DEV)),
                "nor makes a key"
            );
            assert!(state.keys.contains_key(&probe_alias(&DEV)));
        }
        vault.set(token, b"new").unwrap();
        assert_eq!(held(&rig.vault(DEV), token), Some(b"new".to_vec()));
        let state = rig.keystore.0.lock().unwrap();
        assert_ne!(state.keys[&key_alias(&DEV)], key);
        assert_eq!(state.keys.len(), 2, "the key and the probe's");
    }

    #[test]
    fn where_absence_is_proof_there_is_no_probe() {
        let rig = Rig::new();
        rig.vault(DEV).set(VaultItem::DeviceKey, SECRET).unwrap();
        let state = rig.keystore.0.lock().unwrap();
        assert_eq!(state.keys.keys().collect::<Vec<_>>(), [&key_alias(&DEV)]);
    }

    #[test]
    fn a_secret_too_long_is_refused_whole() {
        let rig = Rig::new();
        let vault = rig.vault(DEV);
        let item = server(ServerSecret::SessionToken);
        let longest = vec![b'x'; MAX_SECRET_BYTES];
        vault.set(item, &longest).unwrap();
        assert_eq!(held(&vault, item), Some(longest));
        assert!(vault.set(item, &vec![b'y'; MAX_SECRET_BYTES + 1]).is_err());
        assert_eq!(held(&vault, item).unwrap()[0], b'x', "the old one stands");
    }

    #[test]
    fn without_a_keystore_or_a_directory_everything_is_refused() {
        let rig = Rig::new();
        let keystore: Arc<dyn Keystore> = rig.keystore.clone();
        for vault in [
            KeystoreVault::new(DEV, Some(&rig.parent), None),
            KeystoreVault::new(DEV, None, Some(keystore)),
        ] {
            assert!(vault.refusal().is_some());
            for item in [VaultItem::DeviceKey, server(ServerSecret::CertificatePin)] {
                assert!(vault.get(item).is_err());
                assert!(vault.set(item, SECRET).is_err());
                assert!(vault.add(item, SECRET).is_err());
            }
        }
        assert!(rig.vault(DEV).refusal().is_none());
        assert_eq!(std::fs::read_dir(&rig.parent).unwrap().count(), 0);
    }

    // --- under core's storage ---

    struct NoList;

    impl ListStore for NoList {
        fn read(&self) -> Result<Option<Vec<u8>>, StoreError> {
            Ok(None)
        }
        fn write(&self, _: &[u8]) -> Result<(), StoreError> {
            Ok(())
        }
        fn set_aside(&self) -> Result<String, StoreError> {
            Ok(String::new())
        }
    }

    /// One device key per installation; a lost Keystore key makes a new one, once, and a Keystore
    /// that cannot answer makes none.
    #[test]
    fn the_device_key_is_kept_and_a_lost_keystore_key_makes_one_new_one() {
        let rig = Rig::new();
        let device_key = || Storage::open(rig.vault(DEV), NoList).device_key();
        let first = device_key().unwrap();
        assert_eq!(device_key().unwrap(), first);

        rig.keystore.0.lock().unwrap().down = true;
        assert!(device_key().is_err());
        rig.keystore.0.lock().unwrap().down = false;
        assert_eq!(device_key().unwrap(), first);

        rig.keystore.0.lock().unwrap().keys.clear();
        let second = device_key().unwrap();
        assert_ne!(second, first);
        assert_eq!(device_key().unwrap(), second);
    }
}
