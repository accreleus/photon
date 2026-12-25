//! `platform::fs` for the stub backend: the list file's I/O in plain `std::fs`, so it compiles on
//! any target. Weaker than the Unix version (`unix_fs`): it keeps what `std` can keep and checks
//! the rest before acting:
//!
//! - a symlink or anything but a regular file at the list is refused (checked with
//!   `symlink_metadata` before the open, rather than by `O_NOFOLLOW`);
//! - new files and directories take the process's default permissions (no 0600 / 0700);
//! - setting aside refuses a name already taken (checked before the rename, rather than by
//!   `RENAME_EXCL`);
//! - a [`Folder`] is its resolved path, not an open directory.
//!
//! TODO(Windows): a Windows backend gets its own: `FILE_FLAG_OPEN_REPARSE_POINT` for the open,
//! an owner-only ACL for new files, `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING` for the
//! exclusive rename, and `NtCreateFile` with a `RootDirectory` for the folder.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

/// Open `path` to read, refusing a symlink or anything but a regular file there.
pub fn open_list(path: &Path) -> io::Result<File> {
    if !fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    File::open(path)
}

/// Open a file the person named, to read, following links. Only a regular file, checked before the
/// open.
pub fn open_named(path: &Path) -> io::Result<File> {
    if !fs::metadata(path)?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    File::open(path)
}

/// Create `directory` and its parents.
pub fn create_private_dir(directory: &Path) -> io::Result<()> {
    fs::create_dir_all(directory)
}

/// A new file at `path`, failing if anything is already there (`create_new`).
pub fn create_new_private(path: &Path) -> io::Result<File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// The lock file at `path`, made when it is not there; a symlink or anything but a regular file is
/// refused, checked before the open.
pub fn open_lock(path: &Path) -> io::Result<File> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => return Err(io::ErrorKind::InvalidInput.into()),
        _ => {}
    }
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

/// A directory files are written into: its resolved path (see the module's comment).
pub struct Folder(PathBuf);

impl Folder {
    /// The directory at `path`; anything else there, a symlink included, is an error. Links among
    /// its parents are followed: they are part of the path the person chose.
    pub fn open(path: &Path) -> io::Result<Folder> {
        let path: PathBuf = path.components().collect();
        directory(&path)?;
        fs::canonicalize(path).map(Folder)
    }

    /// Open the file `name` to read, as [`open_list`] does.
    pub fn open_file(&self, name: &str) -> io::Result<File> {
        open_list(&self.entry(name)?)
    }

    /// A new file `name`, failing if anything is already there.
    pub fn create_new(&self, name: &str) -> io::Result<File> {
        create_new_private(&self.entry(name)?)
    }

    /// Remove the file `name`.
    pub fn remove(&self, name: &str) -> io::Result<()> {
        fs::remove_file(self.entry(name)?)
    }

    fn entry(&self, name: &str) -> io::Result<PathBuf> {
        directory(&self.0)?;
        Ok(self.0.join(super::entry_name(name)?))
    }
}

/// An error unless a directory itself, not a symlink to one, is at `path`.
fn directory(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        Ok(())
    } else {
        Err(io::ErrorKind::NotADirectory.into())
    }
}

/// Rename `from` to `to`, refusing when something is already at `to`.
pub fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the set-aside name is taken",
        ));
    }
    fs::rename(from, to)
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::symlink;

    /// The lock file is a regular file at its own name.
    #[test]
    fn a_lock_file_is_not_opened_through_a_link() {
        let root = std::env::temp_dir().join(format!("photon-fs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let (real, link) = (root.join("real"), root.join("start.lock"));
        std::fs::write(&real, "kept").unwrap();
        symlink(&real, &link).unwrap();
        assert!(super::open_lock(&link).is_err());
        assert!(super::open_lock(&root).is_err());
        assert!(crate::platform::start_lock::take(&root).is_err());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "kept");
        std::fs::remove_file(&link).unwrap();
        assert!(super::open_lock(&link).is_ok());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
