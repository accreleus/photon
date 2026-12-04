//! `platform::fs` for the stub backend: the list file's I/O in plain `std::fs`, so it compiles on
//! any target. It keeps what `std` can keep and checks the rest before acting, which leaves a
//! window between the check and the call that the Unix version (`unix_fs`) does not have:
//!
//! - a symlink or anything but a regular file at the list is refused (checked with
//!   `symlink_metadata` before the open, rather than by `O_NOFOLLOW`);
//! - new files and directories take the process's default permissions (no 0600 / 0700);
//! - setting aside refuses a name already taken (checked before the rename, rather than by
//!   `RENAME_EXCL`).
//!
//! TODO(Windows): a Windows backend gets its own: `FILE_FLAG_OPEN_REPARSE_POINT` for the open,
//! an owner-only ACL for new files, and `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING` for the
//! exclusive rename.

use std::fs::{self, File};
use std::io;
use std::path::Path;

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
