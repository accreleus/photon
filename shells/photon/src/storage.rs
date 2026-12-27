//! The OS side of `core::storage`: the Keychain as the secret vault, and a file in
//! `~/Library/Application Support/<app>/` as the server list. What is stored, and when, is core's
//! (`quasar_client_core::storage`); nothing here decides either. The directories are the platform
//! layer's (`platform::app_dirs`): on Linux the XDG ones (`$XDG_CONFIG_HOME/photon`,
//! `$XDG_CACHE_HOME/photon`), and the vault is the backend's (`platform::secure_vault`).
//!
//! The same code serves macOS, iOS and tvOS: the generic-password `SecItem*` calls and the list
//! file are shared. What differs is where the items go. On iOS and tvOS every app's items are in
//! its own data-protection keychain (the app's default access group), where the accessibility
//! class set on each item is enforced, and no item can ever need a dialog, so there is no
//! interaction switch to turn off; `HOME` is the app's data container, so the list lands in the
//! app's own Application Support directory. The macOS specifics follow.
//!
//! - **Keychain.** Generic-password items in the login keychain, one service per item kind
//!   (`core::storage::VaultNaming`: `com.quasar.photon.gpui.<kind>`, `….dev` in debug builds),
//!   the server id (or `device_key`) as the account. The accessibility class is core's per kind,
//!   the Apple shells' classes (`Keychain.swift` lines 344 and 496), set on every item, but the
//!   login keychain does not enforce it (it is a data-protection keychain attribute; Apple
//!   TN3137): what protects these items is the login keychain's encryption and lock, and each
//!   item's access list (README, "What is kept between runs"). Not the data-protection
//!   keychain: an unsigned cargo binary has no `keychain-access-groups` entitlement, and the
//!   data-protection keychain refuses it (`errSecMissingEntitlement`, checked by
//!   `tests/keychain.rs`).
//! - **No dialog, ever.** Every call runs with Keychain user interaction switched off
//!   (`SecKeychainSetUserInteractionAllowed(false)`, process-wide, serialised, restored after),
//!   as `SecurityFrameworkBacking` in `Keychain.swift` does. An item that would need a dialog
//!   (an ACL that does not list this binary: in particular, an item an earlier debug build
//!   created, since each build is a different ad-hoc signature) fails with an error instead.
//!   Items of other apps, the Swift app's included, are never named here: the services differ.
//! - **Server list.** `servers.json`, not trusted (another process or a sync tool may edit it;
//!   core binds every secret to its origin inside the vault, so the list cannot redirect one).
//!   Replaced atomically: written to a temporary file created fresh in the same directory
//!   (`O_CREAT|O_EXCL`, a random name, mode 0600, so an existing file or symlink there is never
//!   opened or followed), synced, then renamed over the list, and the directory synced. Read
//!   without following a symlink and without blocking on a FIFO (`O_NOFOLLOW|O_NONBLOCK`), only
//!   if the opened descriptor is a regular file, and with a size bound ([`MAX_LIST_BYTES`]); core
//!   bounds the number of servers. A list that cannot be read or decoded is renamed aside
//!   (`servers.json.unreadable-<time>-<random>`, with `RENAME_EXCL`, so it never replaces
//!   anything), never overwritten, and the person is told once; at most [`MAX_SET_ASIDE`] such
//!   files are kept, the oldest deleted first. The Keychain items of the servers it listed are
//!   then orphaned: the vault trait has no way to enumerate them, so nothing deletes them.
//!
//! The file calls those guarantees need (`O_NOFOLLOW`, the modes, `RENAME_EXCL`) are the platform
//! layer's (`platform::fs`): the Unix backends keep every one of them; the stub's plain `std::fs`
//! version checks before it acts instead (`platform::portable_fs`).

use std::fs;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use quasar_client_core::storage::{
    BuildFlavor, ListStore, SecretVault, Storage, StoreError, VaultError, VaultItem, VaultNaming,
    PHOTON_APP_ID, SERVER_LIST_FILE,
};
use zeroize::Zeroizing;

/// The Keychain adapter moved to the platform layer (`platform::keychain`); its names stay
/// reachable here for the binaries and `tests/keychain.rs`.
#[cfg(photon_keychain)]
pub use crate::platform::keychain::*;

/// The vault and list the app model uses: this platform's Keychain and list file
/// ([`open`]), or anything else behind the same traits (the model's tests and fixtures).
pub type AppStorage = Storage<AnyVault, AnyList>;

/// Any [`SecretVault`], so one storage type serves the app and its tests.
pub struct AnyVault(Box<dyn SecretVault>);

impl AnyVault {
    pub fn new(vault: impl SecretVault + 'static) -> Self {
        AnyVault(Box::new(vault))
    }
}

impl SecretVault for AnyVault {
    fn get(&self, item: VaultItem) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
        self.0.get(item)
    }
    fn set(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
        self.0.set(item, value)
    }
    fn add(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
        self.0.add(item, value)
    }
    fn delete(&self, item: VaultItem) -> Result<(), VaultError> {
        self.0.delete(item)
    }
}

/// Any [`ListStore`], as [`AnyVault`].
pub struct AnyList(Box<dyn ListStore>);

impl AnyList {
    pub fn new(list: impl ListStore + 'static) -> Self {
        AnyList(Box::new(list))
    }
}

impl ListStore for AnyList {
    fn read(&self) -> Result<Option<Vec<u8>>, StoreError> {
        self.0.read()
    }
    fn write(&self, bytes: &[u8]) -> Result<(), StoreError> {
        self.0.write(bytes)
    }
    fn set_aside(&self) -> Result<String, StoreError> {
        self.0.set_aside()
    }
}

/// This build's naming: debug builds use the `.dev` services and directory, so nothing a debug
/// run or a test does can read, change or delete a release install's data.
pub fn naming() -> VaultNaming {
    VaultNaming::new(
        PHOTON_APP_ID,
        BuildFlavor::from_debug_assertions(cfg!(debug_assertions)),
    )
}

/// Open the app's storage: this build's Keychain services and its server list file. A debug build that
/// was given a folder of its own keeps its secrets in memory and never asks the Keychain, which may
/// not follow the folder (`platform::whose_data`).
pub fn open() -> Result<AppStorage, StoreError> {
    let naming = naming();
    let list = AnyList::new(FileListStore::in_app_dir(&naming)?);
    #[cfg(all(debug_assertions, any(photon_macos, photon_linux)))]
    if crate::platform::whose_data::folder().is_some() {
        let vault = crate::platform::memory_vault::secure_vault(naming);
        return Ok(Storage::open(AnyVault::new(vault), list));
    }
    Ok(Storage::open(
        AnyVault::new(crate::platform::secure_vault(naming)),
        list,
    ))
}

/// This Mac's preferences (Account > Appearance's theme, the menus' A/B swap):
/// `preferences.json` beside the server list, written the list's way (atomic, 0600, a regular
/// file only). Not secret; read at launch. Debug builds honour `PHOTON_PREFERENCES_FILE` instead,
/// so an end-to-end run starts from the defaults and leaves this Mac's own file alone.
pub fn preferences_store() -> Result<FileListStore, StoreError> {
    // `automation` too, explicitly: an end-to-end run must never reach this Mac's own file
    // (the feature also refuses to build without debug assertions, `lib.rs`).
    #[cfg(any(debug_assertions, feature = "automation"))]
    if let Some(file) = std::env::var_os("PHOTON_PREFERENCES_FILE").filter(|file| !file.is_empty())
    {
        return Ok(FileListStore::at(PathBuf::from(file)));
    }
    let list = FileListStore::in_app_dir(&naming())?;
    let dir = list
        .path()
        .parent()
        .ok_or_else(|| StoreError("the server list has no directory".into()))?;
    Ok(FileListStore::at(dir.join(PREFERENCES_FILE)))
}

/// The preferences file's name.
pub const PREFERENCES_FILE: &str = "preferences.json";

/// Where the library's artwork is cached: `~/Library/Caches/<app>[.dev]/artwork` (Linux:
/// `$XDG_CACHE_HOME/photon[-dev]/artwork`, `platform::app_dirs`), beside nothing that matters
/// (the system may empty `Caches`; every file there is fetched again on demand).
/// Debug builds honour `PHOTON_ART_CACHE_DIR` instead, so an end-to-end run starts from an empty
/// cache of its own. `None` without a home directory: memory only.
pub fn artwork_cache_dir() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os("PHOTON_ART_CACHE_DIR").filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    Some(crate::platform::app_dirs::cache_dir(&naming())?.join("artwork"))
}

// --- the server list file ----------------------------------------------------------------------

/// The largest list file read. Far more than [`quasar_client_core::storage::MAX_SERVERS`]
/// entries need; anything larger is treated as unreadable.
pub const MAX_LIST_BYTES: u64 = 1024 * 1024;

/// The most set-aside lists kept next to `servers.json`; older ones are deleted.
pub const MAX_SET_ASIDE: usize = 3;

/// The name prefix of a set-aside list.
const SET_ASIDE_PREFIX: &str = "servers.json.unreadable-";

/// `servers.json` in the app's data directory.
#[derive(Debug, Clone)]
pub struct FileListStore {
    path: PathBuf,
}

impl FileListStore {
    /// `servers.json` in the platform's app directory (`platform::app_dirs::config_dir`):
    /// `~/Library/Application Support/<app>[.dev]/` on Apple's systems,
    /// `$XDG_CONFIG_HOME/photon[-dev]/` on Linux.
    pub fn in_app_dir(naming: &VaultNaming) -> Result<Self, StoreError> {
        let dir = crate::platform::app_dirs::config_dir(naming).map_err(StoreError)?;
        Ok(FileListStore::at(dir.join(SERVER_LIST_FILE)))
    }

    pub fn at(path: PathBuf) -> Self {
        FileListStore { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl ListStore for FileListStore {
    fn read(&self) -> Result<Option<Vec<u8>>, StoreError> {
        let describe =
            |error: std::io::Error| StoreError(format!("{}: {error}", self.path.display()));
        // A symlink at the list's name is not followed, and a FIFO there does not block the
        // open (`platform::fs`).
        let file = match crate::platform::fs::open_list(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(describe(error)),
        };
        // What was opened, not what the path names now (`fstat`, not a second `stat`).
        if !file.metadata().map_err(describe)?.file_type().is_file() {
            return Err(StoreError(format!(
                "{} is not a regular file",
                self.path.display()
            )));
        }
        let mut bytes = Vec::new();
        file.take(MAX_LIST_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(describe)?;
        if bytes.len() as u64 > MAX_LIST_BYTES {
            return Err(StoreError(format!(
                "{} is larger than {MAX_LIST_BYTES} bytes",
                self.path.display()
            )));
        }
        Ok(Some(bytes))
    }

    fn write(&self, bytes: &[u8]) -> Result<(), StoreError> {
        let describe =
            |error: std::io::Error| StoreError(format!("{}: {error}", self.path.display()));
        let directory = self
            .path
            .parent()
            .ok_or_else(|| StoreError("the server list has no directory".into()))?;
        crate::platform::fs::create_private_dir(directory).map_err(describe)?;
        // A fresh file, never an existing one: `create_new` is `O_CREAT|O_EXCL`, which fails on
        // anything already at the path, a symlink included, so nothing planted there is opened
        // or followed, and the mode is the platform's private one (`platform::fs`).
        let temporary = directory.join(format!(".{SERVER_LIST_FILE}.{}.tmp", uuid::Uuid::new_v4()));
        let mut file = crate::platform::fs::create_new_private(&temporary).map_err(describe)?;
        let written = file
            .write_all(bytes)
            .and_then(|()| file.sync_all())
            .and_then(|()| {
                // The browser build's `File` (no file system) has no `Drop`.
                #[cfg_attr(target_family = "wasm", allow(clippy::drop_non_drop))]
                drop(file);
                fs::rename(&temporary, &self.path)
            });
        if let Err(error) = written {
            let _ = fs::remove_file(&temporary);
            return Err(describe(error));
        }
        // The rename itself is durable once the directory is synced.
        if let Ok(directory) = fs::File::open(directory) {
            let _ = directory.sync_all();
        }
        Ok(())
    }

    fn set_aside(&self) -> Result<String, StoreError> {
        // Zero-padded nanoseconds, so names sort oldest first.
        let name = format!(
            "{SET_ASIDE_PREFIX}{:020}-{}",
            unix_nanos(),
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        );
        let aside = self.set_aside_as(&name)?;
        self.prune_set_aside();
        Ok(aside)
    }
}

impl FileListStore {
    /// Rename the list (whatever it is: a file, a symlink, a FIFO) to `name` in the same
    /// directory, failing rather than replacing anything already there (`RENAME_EXCL`).
    fn set_aside_as(&self, name: &str) -> Result<String, StoreError> {
        let aside = self.path.with_file_name(name);
        let describe =
            |error: std::io::Error| StoreError(format!("{}: {error}", self.path.display()));
        crate::platform::fs::rename_exclusive(&self.path, &aside).map_err(describe)?;
        Ok(aside.display().to_string())
    }

    /// Keep the newest [`MAX_SET_ASIDE`] set-aside lists and delete the rest. Best effort. Only
    /// what `set_aside` can have made counts: a file, a symlink or a FIFO, never a directory
    /// (which `remove_file` cannot remove, and which would take a kept place).
    fn prune_set_aside(&self) {
        let Some(directory) = self.path.parent() else {
            return;
        };
        let Ok(entries) = fs::read_dir(directory) else {
            return;
        };
        let mut aside: Vec<std::path::PathBuf> = entries
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.starts_with(SET_ASIDE_PREFIX))
            })
            // The entry itself, not what a symlink names (`d_type`, no `stat` through it).
            .filter(|entry| entry.file_type().is_ok_and(|kind| !kind.is_dir()))
            .map(|entry| entry.path())
            .collect();
        aside.sort();
        let excess = aside.len().saturating_sub(MAX_SET_ASIDE);
        for old in aside.into_iter().take(excess) {
            // `remove_file` unlinks a symlink itself, never its target.
            let _ = fs::remove_file(old);
        }
    }
}

fn unix_nanos() -> u128 {
    quasar_client_core::timing::SystemTime::now()
        .duration_since(quasar_client_core::timing::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("photon-list-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_oversized_list_is_not_read() {
        let dir = scratch();
        let store = FileListStore::at(dir.join(SERVER_LIST_FILE));
        fs::write(store.path(), vec![b' '; MAX_LIST_BYTES as usize + 1]).unwrap();
        assert!(store.read().is_err());
        fs::write(store.path(), vec![b' '; MAX_LIST_BYTES as usize]).unwrap();
        assert!(store.read().is_ok());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_unreadable_list_is_kept_aside_untouched() {
        let dir = scratch();
        let store = FileListStore::at(dir.join(SERVER_LIST_FILE));
        fs::write(store.path(), b"{not json").unwrap();
        let aside = store.set_aside().unwrap();
        assert_eq!(fs::read(&aside).unwrap(), b"{not json");
        assert!(aside.contains("servers.json.unreadable-"), "{aside}");
        assert_eq!(store.read().unwrap(), None, "the list's own name is free");
        fs::remove_dir_all(dir).unwrap();
    }

    /// Setting aside never replaces a file already at the chosen name.
    #[test]
    fn setting_aside_never_overwrites() {
        let dir = scratch();
        let store = FileListStore::at(dir.join(SERVER_LIST_FILE));
        fs::write(store.path(), b"{bad").unwrap();
        let taken = dir.join("servers.json.unreadable-taken");
        fs::write(&taken, b"kept earlier").unwrap();
        assert!(store.set_aside_as("servers.json.unreadable-taken").is_err());
        assert_eq!(fs::read(&taken).unwrap(), b"kept earlier");
        assert_eq!(fs::read(store.path()).unwrap(), b"{bad");
        fs::remove_dir_all(dir).unwrap();
    }

    /// Only the newest few set-aside lists are kept.
    #[test]
    fn at_most_a_few_set_aside_lists_are_kept() {
        let dir = scratch();
        let store = FileListStore::at(dir.join(SERVER_LIST_FILE));
        let mut last = String::new();
        for n in 0..MAX_SET_ASIDE + 2 {
            fs::write(store.path(), format!("{{bad {n}")).unwrap();
            last = store.set_aside().unwrap();
        }
        let aside: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with(SET_ASIDE_PREFIX))
            .collect();
        assert_eq!(aside.len(), MAX_SET_ASIDE, "{aside:?}");
        assert_eq!(
            fs::read(&last).unwrap(),
            format!("{{bad {}", MAX_SET_ASIDE + 1).into_bytes(),
            "the newest was deleted"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// A directory that happens to carry the set-aside prefix is not one of the kept lists: it
    /// is neither counted nor removed, and the newest lists are still kept (#336).
    #[test]
    fn a_directory_among_the_set_aside_lists_is_not_counted() {
        let dir = scratch();
        let store = FileListStore::at(dir.join(SERVER_LIST_FILE));
        // Sorts after every real set-aside list, so it would take one of the kept places.
        let planted = dir.join(format!("{SET_ASIDE_PREFIX}99999999999999999999-dir"));
        fs::create_dir(&planted).unwrap();
        for n in 0..MAX_SET_ASIDE + 2 {
            fs::write(store.path(), format!("{{bad {n}")).unwrap();
            store.set_aside().unwrap();
        }
        let files: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_type().unwrap().is_file())
            .map(|entry| entry.file_name().into_string().unwrap())
            .filter(|name| name.starts_with(SET_ASIDE_PREFIX))
            .collect();
        assert_eq!(files.len(), MAX_SET_ASIDE, "{files:?}");
        assert!(planted.is_dir(), "the directory was touched");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn debug_builds_use_the_dev_names() {
        // This test binary is a debug build.
        let naming = naming();
        assert_eq!(naming.flavor, BuildFlavor::Development);
        let store = FileListStore::in_app_dir(&naming).unwrap();
        // The directory is the platform's (`platform::app_dirs`, whose tests hold each layout's
        // `.dev` name); the list is `servers.json` in it.
        assert_eq!(
            store.path(),
            crate::platform::app_dirs::config_dir(&naming)
                .unwrap()
                .join(SERVER_LIST_FILE)
        );
        assert!(store
            .path()
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(".dev") || name.ends_with("-dev")));
    }
}
