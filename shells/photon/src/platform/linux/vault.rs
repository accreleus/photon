//! Secure storage on Linux: `core::storage`'s secret vault in the Secret Service
//! (`org.freedesktop.secrets`: KWallet, GNOME Keyring, KeePassXC), or, inside a Flatpak, in oo7's
//! portal-keyed file, with a plain file under `$XDG_DATA_HOME/photon[-dev]/` as the fallback when
//! there is neither. The twin of the Apple backends' `platform::keychain`.
//!
//! - **Items.** One generic secret per (service, account), named exactly as the Keychain's are
//!   (`core::storage::VaultNaming`): the attribute `service` is `com.quasar.photon.gpui.<kind>`
//!   (`….dev` in debug builds), `account` is the server id or `device_key`, and the label is the
//!   service, as Keychain Access shows it. Core's accessibility classes have no Secret Service
//!   equivalent: what protects an item is the keyring's encryption and lock.
//! - **Outside a sandbox**, items go in the session bus's Secret Service, in its default
//!   collection (the `default` alias, KWallet's "kdewallet"), made if there is none. A locked
//!   collection is unlocked on first use, which is the desktop's own password prompt; a refused
//!   prompt fails that call (the token is asked for again), it does not change stores.
//! - **Inside a Flatpak** (`/.flatpak-info`), the sandbox has no access to the host's Secret
//!   Service (the manifest asks for none: `--talk-name=org.freedesktop.secrets` would expose every
//!   app's secrets). oo7's `Keyring` takes the Secret portal (`org.freedesktop.portal.Secret`,
//!   served by KWallet or GNOME Keyring) for a key only this app gets, and keeps the items in an
//!   encrypted keyring file in the app's own data directory.
//! - The calls are oo7's (`sotf-oo7`, which GPUI's Linux platform already links), async over
//!   zbus's own executor thread, each driven to completion here with
//!   `futures_lite::future::block_on`.
//! - **The fallback, never silent.** Only with no Secret Service at all (no session bus, no
//!   `org.freedesktop.secrets` on it; in a Flatpak, no Secret portal), secrets go to `secrets` in
//!   the app's data directory (`platform::app_dirs::data_dir`), a 0600 file in a 0700 directory,
//!   read without following a symlink and replaced atomically (`platform::unix_fs`), as the server
//!   list is. Anything running as this user can read it, so the choice is logged with its reason
//!   when it is made.
//! - **Moved back.** When the keyring is usable and that fallback file holds items (from a run
//!   that had no Secret Service), they are moved into the keyring and the file is deleted, with a
//!   log line. If any item cannot be moved, the file stays and is tried again next run.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use futures_lite::future::block_on;
use quasar_client_core::storage::{SecretVault, VaultError, VaultItem, VaultNaming};
use zeroize::Zeroizing;

/// The vault the platform layer hands `storage`: the Secret Service, or the warned file.
pub struct LinuxVault {
    naming: VaultNaming,
    backend: OnceLock<Backend>,
}

/// This build's vault. Nothing is asked of D-Bus until the first item is read or written.
pub fn secure_vault(naming: VaultNaming) -> LinuxVault {
    LinuxVault {
        naming,
        backend: OnceLock::new(),
    }
}

enum Backend {
    Service(SecretService),
    File(FileVault),
    /// Neither store is usable (no Secret Service and no home directory): every call fails.
    None(String),
}

impl LinuxVault {
    fn backend(&self) -> &Backend {
        self.backend.get_or_init(|| {
            let backend = choose(
                SecretService::connect(),
                crate::platform::app_dirs::data_dir(&self.naming),
            );
            if let Backend::Service(service) = &backend {
                crate::log_line!("photon: secrets are kept in {}", service.describe());
                if let Some(dir) = crate::platform::app_dirs::data_dir(&self.naming) {
                    move_into(service, &FileVault::at(dir.join(SECRETS_FILE)));
                }
            }
            backend
        })
    }

    fn key(&self, item: &VaultItem) -> (String, String) {
        (self.naming.service(item), item.account())
    }
}

/// Move the fallback file's items into the keyring and delete the file, logged. Anything that
/// fails leaves the file as it is (a later run tries again); nothing is lost.
fn move_into(service: &SecretService, file: &FileVault) {
    let items = match file.read() {
        Ok(items) if items.is_empty() => return,
        Ok(items) => items,
        Err(error) => {
            crate::log_line!("photon: the old secrets file is not moved: {error}");
            return;
        }
    };
    for (item_service, account, value) in &items {
        if let Err(error) = service.set(item_service, account, value) {
            crate::log_line!(
                "photon: the old secrets file is kept ({}): an item could not be moved to {}: \
                 {error}",
                file.path.display(),
                service.describe()
            );
            return;
        }
    }
    match std::fs::remove_file(&file.path) {
        Ok(()) => crate::log_line!(
            "photon: moved {} secret(s) from {} into {} and deleted the file",
            items.len(),
            file.path.display(),
            service.describe()
        ),
        Err(error) => crate::log_line!(
            "photon: moved {} secret(s) into {}, but {} could not be deleted: {error}",
            items.len(),
            service.describe(),
            file.path.display()
        ),
    }
}

/// The Secret Service if `service` connected, else the file in `data_dir`, each fallback logged
/// with why.
fn choose(service: Result<SecretService, String>, data_dir: Option<PathBuf>) -> Backend {
    let why = match service {
        Ok(service) => return Backend::Service(service),
        Err(why) => why,
    };
    match data_dir {
        Some(dir) => {
            let file = FileVault::at(dir.join(SECRETS_FILE));
            crate::log_line!(
                "photon: WARNING: the Secret Service cannot be used ({why}); secrets are kept in \
                 {} instead (mode 0600: readable by any program running as this user)",
                file.path.display()
            );
            Backend::File(file)
        }
        None => {
            let why = format!("the Secret Service cannot be used ({why}), and HOME is not set");
            crate::log_line!("photon: WARNING: no secret is kept: {why}");
            Backend::None(why)
        }
    }
}

impl SecretVault for LinuxVault {
    fn get(&self, item: VaultItem) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
        let (service, account) = self.key(&item);
        match self.backend() {
            Backend::Service(vault) => vault.get(&service, &account),
            Backend::File(vault) => vault.get(&service, &account),
            Backend::None(why) => Err(VaultError(why.clone())),
        }
    }

    fn set(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
        let (service, account) = self.key(&item);
        match self.backend() {
            Backend::Service(vault) => vault.set(&service, &account, value),
            Backend::File(vault) => vault.put(&service, &account, value, true),
            Backend::None(why) => Err(VaultError(why.clone())),
        }
    }

    fn add(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
        let (service, account) = self.key(&item);
        match self.backend() {
            Backend::Service(vault) => vault.add(&service, &account, value),
            Backend::File(vault) => vault.put(&service, &account, value, false),
            Backend::None(why) => Err(VaultError(why.clone())),
        }
    }

    fn delete(&self, item: VaultItem) -> Result<(), VaultError> {
        let (service, account) = self.key(&item);
        match self.backend() {
            Backend::Service(vault) => vault.delete(&service, &account),
            Backend::File(vault) => vault.delete(&service, &account),
            Backend::None(why) => Err(VaultError(why.clone())),
        }
    }
}

// --- the Secret Service ------------------------------------------------------------------------

/// The keyring: the session's Secret Service (its default collection, opened on first use), or
/// inside a Flatpak oo7's portal-keyed file.
struct SecretService {
    /// Outside a sandbox: the Secret Service, for its default collection. Kept for the session it
    /// opened (the collection's items decrypt under it).
    service: Option<oo7::dbus::Service>,
    /// The keyring, once opened (at once in a sandbox, on first use otherwise).
    keyring: Mutex<Option<std::sync::Arc<oo7::Keyring>>>,
}

/// The attribute names, as libsecret's generic schema and `secret-tool` spell a service's.
const SERVICE: &str = "service";
const ACCOUNT: &str = "account";

/// Flatpak's marker file inside its sandbox.
const FLATPAK_INFO: &str = "/.flatpak-info";

fn failed(operation: &str, error: oo7::Error) -> VaultError {
    VaultError(format!("Secret Service: {operation}: {error}"))
}

impl SecretService {
    /// The keyring, when there is one to use. `Err` only when there is no Secret Service at all:
    /// no session bus or nothing serving `org.freedesktop.secrets` (in a Flatpak: no Secret
    /// portal, and no host service either). A locked or missing default collection is not a
    /// reason: it is unlocked or made on first use. Prompts nothing here.
    fn connect() -> Result<SecretService, String> {
        block_on(async {
            if std::path::Path::new(FLATPAK_INFO).exists() {
                // oo7 sees the sandbox and takes the Secret portal (a host service only if the
                // portal is missing, which the sandbox cannot reach without a talk-name).
                let keyring = oo7::Keyring::new()
                    .await
                    .map_err(|error| format!("no Secret portal in the sandbox: {error}"))?;
                return Ok(SecretService {
                    service: None,
                    keyring: Mutex::new(Some(std::sync::Arc::new(keyring))),
                });
            }
            let service = oo7::dbus::Service::new()
                .await
                .map_err(|error| format!("no Secret Service on the session bus: {error}"))?;
            Ok(SecretService {
                service: Some(service),
                keyring: Mutex::new(None),
            })
        })
    }

    /// Which store this is, for the log.
    fn describe(&self) -> &'static str {
        if self.service.is_some() {
            "the Secret Service"
        } else {
            "the sandbox's keyring (the Secret portal)"
        }
    }

    /// The keyring, opened if it was not, and unlocked if it is locked (the desktop's prompt).
    async fn keyring(&self) -> Result<std::sync::Arc<oo7::Keyring>, VaultError> {
        let opened = self
            .keyring
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let keyring = match (opened, &self.service) {
            (Some(keyring), _) => keyring,
            (None, Some(service)) => {
                // The default collection, made (a prompt) if the service has none.
                let collection = service.default_collection().await.map_err(|error| {
                    VaultError(format!("Secret Service: the default collection: {error}"))
                })?;
                let keyring = std::sync::Arc::new(oo7::Keyring::DBus(collection));
                *self
                    .keyring
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                    Some(std::sync::Arc::clone(&keyring));
                keyring
            }
            (None, None) => return Err(VaultError("Secret Service: no keyring".into())),
        };
        if keyring
            .is_locked()
            .await
            .map_err(|error| failed("lock state", error))?
        {
            crate::log_line!("photon: the keyring is locked; asking the desktop to unlock it");
            keyring
                .unlock()
                .await
                .map_err(|error| failed("unlock", error))?;
        }
        Ok(keyring)
    }

    fn attributes<'a>(service: &'a str, account: &'a str) -> [(&'static str, &'a str); 2] {
        [(SERVICE, service), (ACCOUNT, account)]
    }

    async fn find(
        keyring: &oo7::Keyring,
        service: &str,
        account: &str,
    ) -> Result<Vec<oo7::Item>, VaultError> {
        keyring
            .search_items(&Self::attributes(service, account))
            .await
            .map_err(|error| failed("search", error))
    }

    fn get(&self, service: &str, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
        block_on(async {
            let keyring = self.keyring().await?;
            let Some(item) = Self::find(&keyring, service, account)
                .await?
                .into_iter()
                .next()
            else {
                return Ok(None);
            };
            let secret = item.secret().await.map_err(|error| failed("read", error))?;
            Ok(Some(Zeroizing::new(secret.as_bytes().to_vec())))
        })
    }

    async fn create(
        keyring: &oo7::Keyring,
        service: &str,
        account: &str,
        value: &[u8],
    ) -> Result<(), VaultError> {
        keyring
            .create_item(
                service,
                &Self::attributes(service, account),
                oo7::Secret::blob(value),
                true,
            )
            .await
            .map_err(|error| failed("store", error))
    }

    fn set(&self, service: &str, account: &str, value: &[u8]) -> Result<(), VaultError> {
        // `replace`: an item with the same attributes is swapped in place.
        block_on(async {
            let keyring = self.keyring().await?;
            Self::create(&keyring, service, account, value).await
        })
    }

    /// Only if there is none. The Secret Service has no create-if-absent, so this searches
    /// first; two processes racing may both write, the later one's value standing.
    fn add(&self, service: &str, account: &str, value: &[u8]) -> Result<(), VaultError> {
        block_on(async {
            let keyring = self.keyring().await?;
            if !Self::find(&keyring, service, account).await?.is_empty() {
                return Ok(());
            }
            Self::create(&keyring, service, account, value).await
        })
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), VaultError> {
        block_on(async {
            let keyring = self.keyring().await?;
            keyring
                .delete(&Self::attributes(service, account))
                .await
                .map_err(|error| failed("delete", error))
        })
    }
}

// --- the file fallback -------------------------------------------------------------------------

/// The fallback's file name in the data directory.
const SECRETS_FILE: &str = "secrets";

/// Its first line: the format and its revision.
const HEADER: &str = "photon-secrets 1";

/// The most the file may hold; a larger one is refused, not read.
const MAX_FILE_BYTES: u64 = 1 << 20;

/// Secrets in one 0600 file: a header line, then `<service>\t<account>\t<hex value>` per item.
/// Calls in this process are serialised; another process writing at once may lose an update.
struct FileVault {
    path: PathBuf,
    lock: Mutex<()>,
}

/// The file's items, each value's bytes zeroed on drop.
type Items = Vec<(String, String, Zeroizing<Vec<u8>>)>;

impl FileVault {
    fn at(path: PathBuf) -> FileVault {
        FileVault {
            path,
            lock: Mutex::new(()),
        }
    }

    fn describe(&self, error: impl std::fmt::Display) -> VaultError {
        VaultError(format!("{}: {error}", self.path.display()))
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn read(&self) -> Result<Items, VaultError> {
        use std::io::Read as _;
        let file = match crate::platform::fs::open_list(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(self.describe(error)),
        };
        let metadata = file.metadata().map_err(|error| self.describe(error))?;
        if !metadata.file_type().is_file() {
            return Err(self.describe("not a regular file"));
        }
        let mut text = Zeroizing::new(String::new());
        file.take(MAX_FILE_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(|error| self.describe(error))?;
        if text.len() as u64 > MAX_FILE_BYTES {
            return Err(self.describe(format!("larger than {MAX_FILE_BYTES} bytes")));
        }
        parse(&text).map_err(|error| self.describe(error))
    }

    fn write(&self, items: &Items) -> Result<(), VaultError> {
        use std::io::Write as _;
        let directory = self
            .path
            .parent()
            .ok_or_else(|| self.describe("no directory"))?;
        crate::platform::fs::create_private_dir(directory).map_err(|error| self.describe(error))?;
        let temporary = directory.join(format!(".{SECRETS_FILE}.{}.tmp", uuid::Uuid::new_v4()));
        let text = format_items(items);
        let written = crate::platform::fs::create_new_private(&temporary).and_then(|mut file| {
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temporary, &self.path)
        });
        if let Err(error) = written {
            let _ = std::fs::remove_file(&temporary);
            return Err(self.describe(error));
        }
        if let Ok(directory) = std::fs::File::open(directory) {
            let _ = directory.sync_all();
        }
        Ok(())
    }

    fn get(&self, service: &str, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
        let _guard = self.guard();
        Ok(self
            .read()?
            .into_iter()
            .find(|(s, a, _)| s == service && a == account)
            .map(|(_, _, value)| value))
    }

    /// Store `value`; an item already there is replaced when `replace`, else left as it is.
    fn put(
        &self,
        service: &str,
        account: &str,
        value: &[u8],
        replace: bool,
    ) -> Result<(), VaultError> {
        check_name(service).map_err(|error| self.describe(error))?;
        check_name(account).map_err(|error| self.describe(error))?;
        let _guard = self.guard();
        let mut items = self.read()?;
        match items
            .iter_mut()
            .find(|(s, a, _)| s == service && a == account)
        {
            Some(_) if !replace => return Ok(()),
            Some((_, _, stored)) => *stored = Zeroizing::new(value.to_vec()),
            None => items.push((
                service.to_owned(),
                account.to_owned(),
                Zeroizing::new(value.to_vec()),
            )),
        }
        self.write(&items)
    }

    fn delete(&self, service: &str, account: &str) -> Result<(), VaultError> {
        let _guard = self.guard();
        let mut items = self.read()?;
        let before = items.len();
        items.retain(|(s, a, _)| !(s == service && a == account));
        if items.len() == before {
            return Ok(());
        }
        self.write(&items)
    }
}

/// A service or account fits the line format: not empty, no tab or line break.
fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.contains(['\t', '\n', '\r']) {
        Err(format!("{name:?} cannot name a secret"))
    } else {
        Ok(())
    }
}

fn format_items(items: &Items) -> Zeroizing<String> {
    let mut text = Zeroizing::new(format!("{HEADER}\n"));
    for (service, account, value) in items {
        text.push_str(service);
        text.push('\t');
        text.push_str(account);
        text.push('\t');
        for byte in value.iter() {
            text.push(char::from(HEX[usize::from(byte >> 4)]));
            text.push(char::from(HEX[usize::from(byte & 0xf)]));
        }
        text.push('\n');
    }
    text
}

const HEX: &[u8; 16] = b"0123456789abcdef";

fn parse(text: &str) -> Result<Items, String> {
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return Err(format!("not a secrets file (no \"{HEADER}\" line)"));
    }
    lines
        .filter(|line| !line.is_empty())
        .enumerate()
        .map(|(index, line)| {
            let mut fields = line.split('\t');
            let (Some(service), Some(account), Some(value), None) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                return Err(format!("item {} is malformed", index + 1));
            };
            let value = unhex(value).ok_or_else(|| format!("item {} is malformed", index + 1))?;
            Ok((service.to_owned(), account.to_owned(), value))
        })
        .collect()
}

fn unhex(text: &str) -> Option<Zeroizing<Vec<u8>>> {
    let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Zeroizing::new(Vec::with_capacity(bytes.len() / 2));
    for pair in bytes.chunks(2) {
        out.push(digit(pair[0])? << 4 | digit(pair[1])?);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use quasar_client_core::storage::{BuildFlavor, ServerSecret, PHOTON_APP_ID};
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;

    const DEV: VaultNaming = VaultNaming::new(PHOTON_APP_ID, BuildFlavor::Development);

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("photon-vault-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A vault that fell back to `dir` (the Secret Service refused).
    fn fallen_back(dir: &Path) -> LinuxVault {
        let vault = secure_vault(DEV);
        let backend = choose(
            Err("no session bus (test)".to_owned()),
            Some(dir.to_path_buf()),
        );
        assert!(matches!(backend, Backend::File(_)));
        let _ = vault.backend.set(backend);
        vault
    }

    #[test]
    fn the_fallback_keeps_secrets_in_a_private_file() {
        let dir = scratch();
        let vault = fallen_back(&dir.join("photon-dev"));
        let item = VaultItem::Server(uuid::Uuid::new_v4(), ServerSecret::SessionToken);
        assert_eq!(vault.get(item).unwrap(), None);
        vault.add(item, b"one").unwrap();
        vault.add(item, b"two").unwrap();
        assert_eq!(vault.get(item).unwrap().unwrap().as_slice(), b"one");
        vault.set(item, b"three\tfour\n\0").unwrap();
        vault.set(VaultItem::DeviceKey, b"key").unwrap();

        let path = dir.join("photon-dev").join(SECRETS_FILE);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the file is the user's alone");
        let dir_mode = std::fs::metadata(dir.join("photon-dev"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);

        // Another process (a new vault on the same file) reads what this one wrote.
        let again = fallen_back(&dir.join("photon-dev"));
        assert_eq!(
            again.get(item).unwrap().unwrap().as_slice(),
            b"three\tfour\n\0"
        );
        assert_eq!(
            again.get(VaultItem::DeviceKey).unwrap().unwrap().as_slice(),
            b"key"
        );
        again.delete(item).unwrap();
        again.delete(item).unwrap();
        assert_eq!(vault.get(item).unwrap(), None);
        assert!(vault.get(VaultItem::DeviceKey).unwrap().is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_fallback_never_follows_a_symlink_or_reads_garbage() {
        let dir = scratch();
        let target = dir.join("elsewhere");
        std::fs::write(&target, format!("{HEADER}\n")).unwrap();
        std::os::unix::fs::symlink(&target, dir.join(SECRETS_FILE)).unwrap();
        let vault = fallen_back(&dir);
        assert!(
            vault.get(VaultItem::DeviceKey).is_err(),
            "a symlink is refused"
        );

        std::fs::remove_file(dir.join(SECRETS_FILE)).unwrap();
        std::fs::write(dir.join(SECRETS_FILE), "not secrets\n").unwrap();
        assert!(vault.get(VaultItem::DeviceKey).is_err());
        assert!(
            vault.set(VaultItem::DeviceKey, b"x").is_err(),
            "an unreadable file is not overwritten"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn no_secret_service_and_no_home_refuses_every_call() {
        let vault = secure_vault(DEV);
        let _ = vault
            .backend
            .set(choose(Err("no session bus (test)".to_owned()), None));
        let error = vault.get(VaultItem::DeviceKey).unwrap_err();
        assert!(error.0.contains("no session bus"), "{error}");
        assert!(vault.set(VaultItem::DeviceKey, b"x").is_err());
    }

    #[test]
    fn the_line_format_round_trips_any_bytes() {
        let items: Items = vec![
            (
                "a.token".into(),
                "id".into(),
                Zeroizing::new(vec![0, 255, 9]),
            ),
            ("a.pin".into(), "id".into(), Zeroizing::new(Vec::new())),
        ];
        let parsed = parse(&format_items(&items)).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].2.as_slice(), [0, 255, 9]);
        assert!(parsed[1].2.is_empty());
        assert!(parse(&format!("{HEADER}\na\tb\tzz\n")).is_err());
        assert!(check_name("with\ttab").is_err());
    }

    /// The real Secret Service (KWallet, GNOME Keyring): an item written, read, replaced and
    /// deleted under a fresh server id, in the `.dev` services. Needs the session bus:
    /// `cargo test --lib -- --ignored --nocapture secret_service`.
    /// The fallback file's items move into the real keyring and the file goes. Needs the session
    /// bus: `cargo test --lib -- --ignored --nocapture secret_service`.
    #[test]
    #[ignore = "needs the desktop's Secret Service"]
    fn the_secret_service_takes_the_fallback_files_items() {
        let dir = scratch();
        let file = FileVault::at(dir.join(SECRETS_FILE));
        let item = VaultItem::Server(uuid::Uuid::new_v4(), ServerSecret::SessionToken);
        let vault = secure_vault(DEV);
        let (service, account) = vault.key(&item);
        file.put(&service, &account, b"from the file", true)
            .unwrap();
        let keyring = SecretService::connect().expect("the Secret Service");
        move_into(&keyring, &file);
        assert!(!file.path.exists(), "the file is deleted once moved");
        let _ = vault.backend.set(Backend::Service(keyring));
        assert_eq!(
            vault.get(item).unwrap().unwrap().as_slice(),
            b"from the file"
        );
        vault.delete(item).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "needs the desktop's Secret Service"]
    fn the_secret_service_keeps_and_forgets_an_item() {
        let service = SecretService::connect().expect("the Secret Service");
        let vault = secure_vault(DEV);
        let _ = vault.backend.set(Backend::Service(service));
        let item = VaultItem::Server(uuid::Uuid::new_v4(), ServerSecret::SessionToken);
        assert_eq!(vault.get(item).unwrap(), None);
        vault.add(item, b"first").unwrap();
        vault.add(item, b"second").unwrap();
        assert_eq!(vault.get(item).unwrap().unwrap().as_slice(), b"first");
        vault.set(item, b"third").unwrap();
        assert_eq!(vault.get(item).unwrap().unwrap().as_slice(), b"third");
        let (service, account) = vault.key(&item);
        crate::log_line!("stored and read back: service={service} account={account}");
        vault.delete(item).unwrap();
        vault.delete(item).unwrap();
        assert_eq!(vault.get(item).unwrap(), None);
        crate::log_line!("deleted: nothing left under that account");
    }
}
