//! `platform::fs` for the Unix backends (macOS, iOS and tvOS, Linux, Android): the
//! list file's I/O with the guarantees `storage::FileListStore` documents, and [`Folder`], a
//! chosen directory written into through its own descriptor. A symlink at the list
//! is never followed and a FIFO never blocks the open (`O_NOFOLLOW|O_NONBLOCK`), new files and
//! directories are private to the user (0600, 0700), and setting a list aside never replaces
//! anything (`renamex_np(RENAME_EXCL)` on Darwin, `renameat2(RENAME_NOREPLACE)` on Linux, a name
//! reserved with `O_EXCL` on Android).

use std::ffi::CString;
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd as _, FromRawFd as _};
#[cfg(not(target_os = "android"))]
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

/// Open `path` to read, without following a symlink at it (`O_NOFOLLOW` fails with `ELOOP`) and
/// without blocking on a FIFO (`O_NONBLOCK`; no effect on a regular file). What was opened may
/// still be a FIFO or a device: a reader that cares asks the file it got.
pub fn open_list(path: &Path) -> io::Result<File> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

/// Open a file the person named, to read: links are followed, as in a folder of games made of
/// them, and nothing waits (`O_NONBLOCK`). What was opened may be anything: the reader asks the
/// open file what it is.
pub fn open_named(path: &Path) -> io::Result<File> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
}

/// Create `directory` and its parents, and make `directory` private to the user (0700) even when
/// it was already there with a looser mode. A `directory` owned by another user is refused
/// (`PermissionDenied`), never chmodded or written into. Parents that already exist keep their
/// mode; new ones are 0700.
pub fn create_private_dir(directory: &Path) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    // Checked and changed through one descriptor (`fstat`, `fchmod`), so both are about the same
    // directory. `O_DIRECTORY`: anything else there fails the open.
    let handle = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(directory)?;
    let metadata = handle.metadata()?;
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    if metadata.uid() != me {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} belongs to uid {}, not this user (uid {me})",
                directory.display(),
                metadata.uid()
            ),
        ));
    }
    if metadata.mode() & 0o7777 != 0o700 {
        handle.set_permissions(fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// A new file at `path`, readable only by the user (0600). `create_new` is `O_CREAT|O_EXCL`:
/// anything already there, a symlink included, fails the call, so nothing planted is opened or
/// followed.
pub fn create_new_private(path: &Path) -> io::Result<File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// The lock file at `path`, made private (0600) when it is not there: never through a symlink,
/// and never anything but a regular file.
pub fn open_lock(path: &Path) -> io::Result<File> {
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(file)
}

/// A directory held open. Every file in it is opened, created and removed relative to this
/// descriptor (`openat`, `unlinkat`), never by the directory's path again, so they are all in the
/// directory that was opened, whatever has its name since.
pub struct Folder(File);

impl Folder {
    /// Open the directory at `path`; anything else there, a symlink included, is an error. Links
    /// among its parents are followed: they are part of the path the person chose.
    pub fn open(path: &Path) -> io::Result<Folder> {
        // Without a trailing slash, which would have the system resolve the last name first.
        let path: PathBuf = path.components().collect();
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)
            .map(Folder)
    }

    /// Open the file `name` to read, as [`open_list`] does.
    pub fn open_file(&self, name: &str) -> io::Result<File> {
        self.open_at(name, libc::O_RDONLY | libc::O_NONBLOCK)
    }

    /// A new file `name`, failing if anything is already there (`O_CREAT|O_EXCL`), with the
    /// process's default permissions: it is the person's, not the app's.
    pub fn create_new(&self, name: &str) -> io::Result<File> {
        self.open_at(name, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL)
    }

    /// Remove the file `name`.
    pub fn remove(&self, name: &str) -> io::Result<()> {
        let name = CString::new(super::entry_name(name)?)?;
        // SAFETY: an open descriptor and a valid NUL-terminated name.
        match unsafe { libc::unlinkat(self.0.as_raw_fd(), name.as_ptr(), 0) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    fn open_at(&self, name: &str, flags: libc::c_int) -> io::Result<File> {
        const MODE: libc::c_uint = 0o666; // less the process's umask
        let name = CString::new(super::entry_name(name)?)?;
        let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        loop {
            // SAFETY: an open descriptor and a valid NUL-terminated name; the mode is read only
            // with `O_CREAT`.
            let fd = unsafe { libc::openat(self.0.as_raw_fd(), name.as_ptr(), flags, MODE) };
            if fd >= 0 {
                // SAFETY: a descriptor just opened, owned by nothing else.
                return Ok(unsafe { File::from_raw_fd(fd) });
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
}

/// Rename `from` (whatever it is: a file, a symlink, a FIFO) to `to`, failing rather than
/// replacing anything already at `to`.
#[cfg(not(target_os = "android"))]
pub fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: two valid NUL-terminated paths.
    #[cfg(target_vendor = "apple")]
    let status = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    // SAFETY: two valid NUL-terminated paths, both relative to the working directory.
    #[cfg(target_os = "linux")]
    let status = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Rename `from` to `to`, failing rather than replacing anything already at `to`.
#[cfg(target_os = "android")]
pub use self::rename_reserving as rename_exclusive;

/// [`rename_exclusive`] on Android, whose C library has `renameat2` only from API 30 (the app runs
/// from 28); compiled for any target's tests. `to` is first reserved with a file of our own (`O_CREAT|O_EXCL`, so anything
/// already there fails the call and is left alone), which the rename then replaces. The directory
/// is the app's own and private (0700), so nothing else can take the name in between.
#[cfg(any(target_os = "android", test))]
pub fn rename_reserving(from: &Path, to: &Path) -> io::Result<()> {
    drop(create_new_private(to)?);
    fs::rename(from, to).inspect_err(|_| {
        let _ = fs::remove_file(to);
    })
}

/// `storage::FileListStore` over these calls: the guarantees only Unix gives (symlinks, FIFOs,
/// modes). The portable ones stay with `storage`'s own tests.
#[cfg(test)]
mod tests {
    #[cfg(not(target_os = "android"))]
    use std::ffi::CString;
    use std::fs;
    #[cfg(not(target_os = "android"))]
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::{Path, PathBuf};

    use quasar_client_core::storage::{ListStore as _, SERVER_LIST_FILE};

    use crate::storage::FileListStore;

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("photon-list-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn mode(path: &Path) -> u32 {
        std::os::unix::fs::PermissionsExt::mode(&fs::symlink_metadata(path).unwrap().permissions())
            & 0o777
    }

    /// Nothing already in the directory is opened or followed: not a symlink planted at the
    /// old fixed temporary name, and the list ends up a regular 0600 file even if the one it
    /// replaces was world-readable.
    #[test]
    fn the_list_is_written_through_a_fresh_private_file() {
        let dir = scratch();
        let store = FileListStore::at(dir.join(SERVER_LIST_FILE));
        let victim = dir.join("victim");
        fs::write(&victim, b"untouched").unwrap();
        std::os::unix::fs::symlink(&victim, dir.join("servers.json.tmp")).unwrap();
        fs::write(store.path(), b"old").unwrap();
        fs::set_permissions(
            store.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o644),
        )
        .unwrap();

        store.write(b"new").unwrap();
        assert_eq!(
            fs::read(&victim).unwrap(),
            b"untouched",
            "a symlink was followed"
        );
        assert_eq!(store.read().unwrap(), Some(b"new".to_vec()));
        assert!(fs::symlink_metadata(store.path())
            .unwrap()
            .file_type()
            .is_file());
        assert_eq!(mode(store.path()), 0o600, "the old file's mode was kept");
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".tmp") && name != "servers.json.tmp")
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        fs::remove_dir_all(dir).unwrap();
    }

    /// Android's exclusive rename moves a file to a free name, leaves both alone when the name is
    /// taken (by a dangling symlink too), and leaves no reservation behind when it fails.
    #[test]
    fn the_reserving_rename_never_replaces_and_leaves_nothing_behind() {
        let dir = scratch();
        let (from, to) = (dir.join("servers.json"), dir.join("aside"));
        fs::write(&from, b"list").unwrap();
        super::rename_reserving(&from, &to).unwrap();
        assert!(!from.exists());
        assert_eq!(fs::read(&to).unwrap(), b"list");

        fs::write(&from, b"newer").unwrap();
        let taken = super::rename_reserving(&from, &to).unwrap_err();
        assert_eq!(taken.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(
            fs::read(&to).unwrap(),
            b"list",
            "the taken name was replaced"
        );
        assert_eq!(fs::read(&from).unwrap(), b"newer");
        let link = dir.join("link");
        std::os::unix::fs::symlink("nowhere", &link).unwrap();
        assert!(super::rename_reserving(&from, &link).is_err());
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());

        let free = dir.join("free");
        assert!(super::rename_reserving(&dir.join("missing"), &free).is_err());
        assert!(!free.exists(), "the reservation was left behind");
        fs::remove_dir_all(dir).unwrap();
    }

    /// A symlink at the list's name is not followed: it is an unreadable list, set aside itself,
    /// and what it points at is untouched.
    #[test]
    fn a_symlinked_list_is_not_followed() {
        let dir = scratch();
        let store = FileListStore::at(dir.join(SERVER_LIST_FILE));
        let target = dir.join("elsewhere.json");
        fs::write(&target, br#"{"version":1,"servers":[]}"#).unwrap();
        std::os::unix::fs::symlink(&target, store.path()).unwrap();
        assert!(store.read().is_err(), "the symlink was followed");
        let aside = store.set_aside().unwrap();
        assert!(fs::symlink_metadata(&aside)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            fs::read(&target).unwrap(),
            br#"{"version":1,"servers":[]}"#,
            "the target was touched"
        );
        assert_eq!(store.read().unwrap(), None);
        fs::remove_dir_all(dir).unwrap();
    }

    /// A FIFO at the list's name does not block the launch: the read returns an error at once.
    /// Not on Android, whose policy (SELinux) lets neither an app nor `adb shell` make a FIFO.
    #[cfg(not(target_os = "android"))]
    #[test]
    fn a_fifo_at_the_list_does_not_block() {
        let dir = scratch();
        let path = dir.join(SERVER_LIST_FILE);
        let c_path = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let store = FileListStore::at(path);
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = store.clone();
        std::thread::spawn(move || {
            let _ = tx.send(reader.read());
        });
        let read = rx
            .recv_timeout(quasar_client_core::timing::Duration::from_secs(2))
            .expect("reading the list blocked on a FIFO");
        assert!(read.is_err());
        let aside = store.set_aside().unwrap();
        assert!(std::os::unix::fs::FileTypeExt::is_fifo(
            &fs::symlink_metadata(&aside).unwrap().file_type()
        ));
        fs::remove_dir_all(dir).unwrap();
    }

    /// A directory that was already there loosely (0755, as `mkdir` makes one) is made 0700.
    #[test]
    fn an_existing_directory_is_made_private() {
        let dir = scratch();
        let private = dir.join("photon-dev");
        fs::create_dir(&private).unwrap();
        fs::set_permissions(
            &private,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        super::create_private_dir(&private).unwrap();
        assert_eq!(mode(&private), 0o700);
        // A file where the directory should be is refused.
        let file = dir.join("not-a-dir");
        fs::write(&file, b"").unwrap();
        assert!(super::create_private_dir(&file).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    /// Another user's directory is refused, and its mode left alone. Not on Android, which has no
    /// `/usr/share`.
    #[cfg(not(target_os = "android"))]
    #[test]
    fn another_users_directory_is_refused() {
        // SAFETY: `geteuid` has no preconditions.
        if unsafe { libc::geteuid() } == 0 {
            return; // root owns the directory below: nothing to refuse.
        }
        let theirs = Path::new("/usr/share");
        let before = mode(theirs);
        let error = super::create_private_dir(theirs).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(mode(theirs), before);
    }

    #[test]
    fn the_list_file_is_replaced_whole_and_private() {
        let dir = std::env::temp_dir().join(format!("photon-list-{}", uuid::Uuid::new_v4()));
        let store = FileListStore::at(dir.join("nested").join(SERVER_LIST_FILE));
        assert_eq!(store.read().unwrap(), None);
        store.write(b"first").unwrap();
        store.write(b"second").unwrap();
        assert_eq!(store.read().unwrap(), Some(b"second".to_vec()));
        let mode = fs::metadata(store.path()).unwrap().permissions();
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
            0o600
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// `launch_link::read_launcher_file`: a named pipe, a device and a directory are refused at
    /// once (opening the pipe would wait for a writer), by their own names or through a link, and
    /// so is a link to nothing. All with the one error.
    /// Not on Android, where no FIFO can be made.
    #[cfg(not(target_os = "android"))]
    #[test]
    fn a_launcher_file_that_is_no_file_is_refused_without_waiting() {
        use crate::launch_link::{read_launcher_file, LinkError};

        let root = scratch();
        let fifo = root.join("Doom.photon");
        let name = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let targets = [
            fifo,
            PathBuf::from("/dev/zero"),
            root.clone(),
            root.join("missing.photon"),
        ];
        for (at, target) in targets.into_iter().enumerate() {
            let link = root.join(format!("link-{at}.photon"));
            std::os::unix::fs::symlink(&target, &link).unwrap();
            for path in [target, link] {
                let (sent, answer) = std::sync::mpsc::channel();
                let asked = path.clone();
                std::thread::spawn(move || sent.send(read_launcher_file(&asked)));
                let read = answer
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap_or_else(|_| panic!("{} was waited on", path.display()));
                assert_eq!(read, Err(LinkError::NotALaunchLink), "{}", path.display());
            }
        }
        fs::remove_dir_all(&root).unwrap();
    }

    /// What decides is the file that was opened, whatever its name leads to a moment later: with a
    /// launcher file and a named pipe taking turns at one name, every read is answered at once. Not
    /// on Android, where no FIFO can be made.
    #[cfg(not(target_os = "android"))]
    #[test]
    fn a_launcher_file_is_judged_once_it_is_open() {
        use crate::launch_link::{read_launcher_file, LaunchRequest, LinkError};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let root = scratch();
        let path = root.join("Doom.photon");
        let request = LaunchRequest {
            app_id: uuid::Uuid::from_u128(9),
            server: None,
        };
        fs::write(&path, request.link()).unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let (turning, names) = (Arc::clone(&done), path.clone());
        let turns = std::thread::spawn(move || {
            let next = names.with_extension("next");
            let c_next = CString::new(next.as_os_str().as_bytes()).unwrap();
            while !turning.load(Ordering::Relaxed) {
                // SAFETY: a valid NUL-terminated path.
                assert_eq!(unsafe { libc::mkfifo(c_next.as_ptr(), 0o600) }, 0);
                fs::rename(&next, &names).unwrap();
                fs::write(&next, request.link()).unwrap();
                fs::rename(&next, &names).unwrap();
            }
        });
        let (sent, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for _ in 0..5_000 {
                if sent.send(read_launcher_file(&path)).is_err() {
                    return;
                }
            }
        });
        let mut read = 0;
        for _ in 0..5_000 {
            match answer.recv_timeout(std::time::Duration::from_secs(5)) {
                Ok(Ok(asked)) => {
                    assert_eq!(asked, request);
                    read += 1;
                }
                Ok(Err(error)) => assert_eq!(error, LinkError::NotALaunchLink),
                Err(_) => panic!("a read waited on the pipe"),
            }
        }
        done.store(true, Ordering::Relaxed);
        turns.join().unwrap();
        assert!(read > 0);
        fs::remove_dir_all(&root).unwrap();
    }

    /// The lock file is one of ours, never what a link at its name leads to.
    #[test]
    fn a_lock_file_is_not_opened_through_a_link() {
        let root = scratch();
        let (real, link) = (root.join("real"), root.join("start.lock"));
        fs::write(&real, "kept").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(super::open_lock(&link).is_err());
        assert!(crate::platform::start_lock::take(&root).is_err());
        assert_eq!(fs::read_to_string(&real).unwrap(), "kept");
        fs::remove_file(&link).unwrap();
        assert!(super::open_lock(&link).is_ok());
        assert_eq!(mode(&link), 0o600);
        fs::remove_dir_all(&root).unwrap();
    }

    /// No program this app starts is given the folder, a file in it or the lock.
    #[test]
    fn what_is_open_is_not_passed_on() {
        use std::os::fd::AsRawFd as _;

        let root = scratch();
        let folder = super::Folder::open(&root).unwrap();
        let made = folder.create_new("a").unwrap();
        let read = folder.open_file("a").unwrap();
        let lock = super::open_lock(&root.join("lock")).unwrap();
        for file in [&folder.0, &made, &read, &lock] {
            // SAFETY: an open descriptor.
            let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFD) };
            assert_eq!(flags & libc::FD_CLOEXEC, libc::FD_CLOEXEC);
        }
        fs::remove_dir_all(&root).unwrap();
    }

    /// Folders of games may hold links to the files.
    #[test]
    fn a_link_to_a_launcher_file_is_read() {
        use crate::launch_link::{read_launcher_file, LaunchRequest};

        let root = scratch();
        let real = root.join("Doom.photon");
        let request = LaunchRequest {
            app_id: uuid::Uuid::from_u128(9),
            server: None,
        };
        fs::write(&real, request.link()).unwrap();
        let link = root.join("link.photon");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        for path in [real, link] {
            assert_eq!(read_launcher_file(&path), Ok(request));
        }
        fs::remove_dir_all(&root).unwrap();
    }

    /// Only a directory itself is opened, however its path is spelt.
    #[test]
    fn a_folder_is_a_directory_and_not_a_link() {
        let root = scratch();
        let games = root.join("games");
        fs::create_dir(&games).unwrap();
        fs::write(root.join("file"), "").unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&games, &link).unwrap();
        assert!(super::Folder::open(&games).is_ok());
        assert!(super::Folder::open(&games.join("")).is_ok());
        for path in [link.clone(), link.join(""), root.join("file")] {
            assert!(super::Folder::open(&path).is_err(), "{}", path.display());
        }
        fs::remove_dir_all(&root).unwrap();
    }

    /// An export writes into the folder that was opened, whatever has its name by then.
    #[test]
    fn an_export_writes_only_inside_the_folder_that_was_opened() {
        use uuid::Uuid;

        let root = scratch();
        let (games, moved, elsewhere) = (
            root.join("games"),
            root.join("moved"),
            root.join("elsewhere"),
        );
        fs::create_dir(&games).unwrap();
        fs::create_dir(&elsewhere).unwrap();
        let folder = super::Folder::open(&games).unwrap();
        fs::rename(&games, &moved).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &games).unwrap();
        let apps = [(Uuid::from_u128(1), "Doom".to_owned())];
        for _ in 0..2 {
            let report = crate::launcher_files::export(&folder, Uuid::nil(), &apps);
            assert_eq!((report.written, report.failed), (1, 0));
        }
        assert!(moved.join("Doom.photon").is_file());
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
        fs::remove_dir_all(&root).unwrap();
    }

    /// `launcher_files::export`: a symlink where a file would go is not followed, even to a
    /// launcher file of ours.
    #[test]
    fn an_export_follows_no_symlink_in_the_folder() {
        use crate::launch_link::LaunchRequest;
        use uuid::Uuid;

        let root = scratch();
        let folder = root.join("games");
        fs::create_dir(&folder).unwrap();
        let outside = root.join("outside");
        let link = LaunchRequest {
            app_id: Uuid::from_u128(9),
            server: None,
        }
        .link();
        fs::write(&outside, &link).unwrap();
        std::os::unix::fs::symlink(&outside, folder.join("Doom.photon")).unwrap();
        std::os::unix::fs::symlink("nowhere", folder.join("Myst.photon")).unwrap();
        let apps = [
            (Uuid::from_u128(1), "Doom".to_owned()),
            (Uuid::from_u128(2), "Myst".to_owned()),
        ];
        let folder = super::Folder::open(&folder).unwrap();
        let report = crate::launcher_files::export(&folder, Uuid::nil(), &apps);
        assert_eq!((report.written, report.skipped), (0, 2));
        assert_eq!(fs::read_to_string(&outside).unwrap(), link);
        fs::remove_dir_all(&root).unwrap();
    }
}
