//! Whose data a debug build uses: the person's own, or a folder that a test made for it.
//!
//! A debug build started by a test or a script would read the saved servers and the keychain
//! entries of the person logged in. So one that is told nothing does not start: it says in one line
//! what to set, and ends. `main` does that ([`settle`]) once it has read the command line, before a
//! file, a window, the keychain or a connection.
//!
//! - `PHOTON_DATA=mine`: the person's own data. For a person only: no test, script or CI job may set
//!   it (`scripts/check/check-photon-starts.py`).
//! - `PHOTON_DATA=<folder>` with `PHOTON_TIME_LIMIT_S=<seconds>`: the folder is the app's home folder,
//!   its secrets stay in memory, and macOS or Linux ends the process at the limit, whatever it does.
//!
//! What a folder does not cover: AppKit keeps a few window settings of its own in the account's
//! `Library/Preferences`, which follow no variable. Nothing of Photon's is in them.
//!
//! Debug builds of the macOS and Linux app only: this module is not compiled into a release build, and
//! the apps on iOS, tvOS and Android have a container of their own.

use std::ffi::OsString;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Whose data: [`MINE`], or a folder.
const DATA: &str = "PHOTON_DATA";
const MINE: &str = "mine";
/// Beside a folder: after how many seconds the process is ended.
const TIME_LIMIT: &str = "PHOTON_TIME_LIMIT_S";
const LONGEST_S: u32 = 24 * 60 * 60;

/// What a refused start says to do.
const HOW: &str = "set PHOTON_DATA=mine to use your own data (a person only), or \
                   PHOTON_DATA=<a folder made for this run> PHOTON_TIME_LIMIT_S=<seconds> for a \
                   test or a script";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Data {
    Mine,
    Folder { folder: PathBuf, limit_s: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    Untold,
    NoFolder,
    HomeFolder,
    NoLimit,
    MineWithLimit,
}

impl Refusal {
    fn why(self) -> &'static str {
        match self {
            Refusal::Untold => "nobody said whose data to use",
            Refusal::NoFolder => "PHOTON_DATA is neither `mine` nor the full path of a folder",
            Refusal::HomeFolder => "PHOTON_DATA is this account's home folder, or holds it",
            Refusal::NoLimit => "a folder needs a time limit, from 1 to 86400 seconds",
            Refusal::MineWithLimit => {
                "a run with a time limit is a test's, which may not use a person's own data"
            }
        }
    }
}

/// Decide it from the environment (`var`). `home`: the account's home folder, asked for only where a
/// folder is named, so a start that is told nothing looks at nothing but its environment.
fn decide(
    var: &dyn Fn(&str) -> Option<OsString>,
    home: &dyn Fn() -> Option<PathBuf>,
) -> Result<Data, Refusal> {
    let var = |name| var(name).filter(|value| !value.is_empty());
    let data = var(DATA).ok_or(Refusal::Untold)?;
    let limit = var(TIME_LIMIT);
    if data == MINE {
        return match limit {
            None => Ok(Data::Mine),
            Some(_) => Err(Refusal::MineWithLimit),
        };
    }
    let folder = Path::new(&data)
        .is_absolute()
        .then(|| Path::new(&data).canonicalize().ok())
        .flatten()
        .filter(|folder| folder.is_dir())
        .ok_or(Refusal::NoFolder)?;
    let limit_s = limit
        .and_then(|limit| limit.to_str()?.parse().ok())
        .filter(|limit| (1..=LONGEST_S).contains(limit))
        .ok_or(Refusal::NoLimit)?;
    // By what the file system says is the same folder, not by its name: a link, or other capitals.
    let same = |one: &Path, other: &Path| match (one.metadata(), other.metadata()) {
        (Ok(one), Ok(other)) => (one.dev(), one.ino()) == (other.dev(), other.ino()),
        _ => false,
    };
    let home = home()
        .and_then(|home| home.canonicalize().ok())
        .ok_or(Refusal::HomeFolder)?;
    if home.ancestors().any(|above| same(above, &folder)) {
        return Err(Refusal::HomeFolder);
    }
    Ok(Data::Folder { folder, limit_s })
}

static FOLDER: OnceLock<PathBuf> = OnceLock::new();

/// The folder this process was given in place of the person's own data.
pub fn folder() -> Option<&'static Path> {
    FOLDER.get().map(PathBuf::as_path)
}

/// Settle whose data this process uses, or end it. The first thing that `main` does, once it has read
/// the command line: it may change the environment, which nothing else may be reading yet.
pub fn settle() {
    let var = |name: &str| std::env::var_os(name);
    match decide(&var, &account_home) {
        Ok(Data::Mine) => {}
        Ok(Data::Folder { folder, limit_s }) => {
            end_after(limit_s);
            std::env::set_var("HOME", &folder);
            for base in [
                "XDG_CONFIG_HOME",
                "XDG_CACHE_HOME",
                "XDG_DATA_HOME",
                "XDG_STATE_HOME",
            ] {
                std::env::remove_var(base);
            }
            let _ = FOLDER.set(folder);
        }
        Err(refusal) => {
            crate::log_line!("photon: not started: {}; {HOW}", refusal.why());
            #[cfg(photon_macos)]
            if opened_by_hand(&var) {
                say_it_in_a_window(refusal);
            }
            std::process::exit(2);
        }
    }
}

/// Have the system end this process after `seconds`. Nothing here handles the signal, and no thread
/// that hangs can hold it up. A parent that ignored or blocked it would have passed that on.
fn end_after(seconds: u32) {
    // SAFETY: plain calls on a signal set of this frame, before any other thread exists.
    unsafe {
        libc::signal(libc::SIGALRM, libc::SIG_DFL);
        let mut alarm = std::mem::zeroed::<libc::sigset_t>();
        libc::sigemptyset(&mut alarm);
        libc::sigaddset(&mut alarm, libc::SIGALRM);
        libc::sigprocmask(libc::SIG_UNBLOCK, &alarm, std::ptr::null_mut());
        libc::alarm(seconds);
    }
}

/// The account's home folder as the system has it: `HOME` may already be a test's.
fn account_home() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt as _;
    // SAFETY: called before any other thread exists; the entry is read before another call.
    unsafe {
        let entry = libc::getpwuid(libc::getuid());
        if entry.is_null() || (*entry).pw_dir.is_null() {
            return None;
        }
        let directory = std::ffi::CStr::from_ptr((*entry).pw_dir);
        Some(PathBuf::from(std::ffi::OsStr::from_bytes(
            directory.to_bytes(),
        )))
    }
}

/// Whether the Finder, the Dock or `open` started this app, and so nobody reads what it prints. A
/// program that starts the executable itself is never answered with a window: it has a terminal, or
/// it is the parent, or macOS's name for the service is not this app's. Nor is one that set a limit.
#[cfg(photon_macos)]
fn opened_by_hand(var: &dyn Fn(&str) -> Option<OsString>) -> bool {
    use quasar_client_core::storage::PHOTON_APP_ID;
    use std::io::IsTerminal as _;
    let terminal = std::io::stdin().is_terminal()
        || std::io::stdout().is_terminal()
        || std::io::stderr().is_terminal();
    by_launch_services(
        var("XPC_SERVICE_NAME")
            .as_ref()
            .and_then(|name| name.to_str()),
        std::os::unix::process::parent_id(),
        PHOTON_APP_ID,
    ) && !terminal
        && var(TIME_LIMIT).is_none()
}

/// Launch Services starts an app from launchd, as a service named after its bundle.
#[cfg(any(photon_macos, test))]
fn by_launch_services(service: Option<&str>, parent: u32, app: &str) -> bool {
    parent == 1
        && service
            .and_then(|name| name.strip_prefix("application."))
            .and_then(|name| name.strip_prefix(app))
            .is_some_and(|rest| rest.starts_with('.'))
}

/// One plain window of macOS's own, drawn by another process: this one starts no app, so it reads and
/// writes no settings, and touches neither the keychain nor the network. It goes by itself.
#[cfg(photon_macos)]
fn say_it_in_a_window(refusal: Refusal) {
    use core_foundation::base::TCFType as _;
    use core_foundation::string::{CFString, CFStringRef};
    use std::ffi::c_void;
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFUserNotificationDisplayAlert(
            timeout: f64,
            flags: usize,
            icon: *const c_void,
            sound: *const c_void,
            localization: *const c_void,
            header: CFStringRef,
            message: CFStringRef,
            default_button: CFStringRef,
            alternate_button: CFStringRef,
            other_button: CFStringRef,
            response: *mut usize,
        ) -> i32;
    }
    const SECONDS: f64 = 300.0;
    let header = CFString::new("This development copy of Photon did not start");
    let message = CFString::new(&format!(
        "The reason: {}.\n\nTo use it with your own servers, install it from the source folder:\n\n\
         scripts/build/photon-build.sh macos --install\n\nOr start it in Terminal with \
         PHOTON_DATA=mine.",
        refusal.why()
    ));
    let null = std::ptr::null();
    let mut response = 0;
    // SAFETY: the strings outlive the call, which returns once the window is closed; the rest may be
    // null.
    unsafe {
        CFUserNotificationDisplayAlert(
            SECONDS,
            0,
            null,
            null,
            null,
            header.as_concrete_TypeRef(),
            message.as_concrete_TypeRef(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            &mut response,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decide with these variables and `home` as the account's home folder.
    fn with(pairs: &[(&str, &str)], home: &Path) -> Result<Data, Refusal> {
        let var = |name: &str| {
            let (_, value) = pairs.iter().find(|(key, _)| *key == name)?;
            Some(OsString::from(value))
        };
        decide(&var, &|| Some(home.to_owned()))
    }

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let folder = std::env::temp_dir().join(format!("photon-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(folder.join("users/a/work")).unwrap();
            std::fs::create_dir_all(folder.join("own")).unwrap();
            Scratch(folder.canonicalize().unwrap())
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_start_that_is_told_nothing_is_refused_and_looks_nowhere() {
        for pairs in [&[][..], &[("PHOTON_DATA", "")], &[(TIME_LIMIT, "60")]] {
            let var = |name: &str| {
                let (_, value) = pairs.iter().find(|(key, _)| *key == name)?;
                Some(OsString::from(value))
            };
            let looked = || panic!("the home folder was asked for");
            assert_eq!(decide(&var, &looked), Err(Refusal::Untold), "{pairs:?}");
        }
    }

    #[test]
    fn a_persons_own_data_goes_without_a_limit() {
        let scratch = Scratch::new();
        assert_eq!(with(&[(DATA, "mine")], &scratch.0), Ok(Data::Mine));
        let limited = [(DATA, "mine"), (TIME_LIMIT, "60")];
        assert_eq!(with(&limited, &scratch.0), Err(Refusal::MineWithLimit));
    }

    #[test]
    fn a_folder_needs_a_limit_and_has_to_be_one() {
        let scratch = Scratch::new();
        let home = scratch.0.join("users/a");
        let own = scratch.0.join("own");
        let folder = |data: &str, limit: &str| with(&[(DATA, data), (TIME_LIMIT, limit)], &home);
        assert_eq!(
            folder(own.to_str().unwrap(), "60"),
            Ok(Data::Folder {
                folder: own.clone(),
                limit_s: 60
            })
        );
        for limit in ["", "0", "-1", "86401", "1.5", "a minute"] {
            let asked = folder(own.to_str().unwrap(), limit);
            assert_eq!(asked, Err(Refusal::NoLimit), "{limit:?}");
        }
        std::fs::write(scratch.0.join("file"), "").unwrap();
        for data in ["own", "Mine", "~/own"] {
            assert_eq!(folder(data, "60"), Err(Refusal::NoFolder), "{data}");
        }
        for data in ["file", "missing"] {
            let data = scratch.0.join(data);
            assert_eq!(
                folder(data.to_str().unwrap(), "60"),
                Err(Refusal::NoFolder),
                "{data:?}"
            );
        }
    }

    #[test]
    fn the_accounts_home_is_no_folder_of_its_own_by_any_name() {
        let scratch = Scratch::new();
        let home = scratch.0.join("users/a");
        let folder = |data: &Path| {
            let pairs = [(DATA, data.to_str().unwrap()), (TIME_LIMIT, "60")];
            with(&pairs, &home)
        };
        let link = scratch.0.join("link");
        std::os::unix::fs::symlink(&home, &link).unwrap();
        for data in [
            home.clone(),
            home.join("work/.."),
            link,
            scratch.0.join("users"),
            scratch.0.clone(),
            PathBuf::from("/"),
        ] {
            assert_eq!(folder(&data), Err(Refusal::HomeFolder), "{data:?}");
        }
        // One below it is a folder of its own, as a checkout's `build/` is.
        assert!(folder(&home.join("work")).is_ok());
        // An account whose home folder is not known: nothing says that this is not it.
        let var = |name: &str| {
            Some(match name {
                DATA => scratch.0.join("own").into_os_string(),
                _ => OsString::from("60"),
            })
        };
        assert_eq!(decide(&var, &|| None), Err(Refusal::HomeFolder));
    }

    /// The line can be copied from: it names the variables, and both forms.
    #[test]
    fn a_refusal_is_one_line_that_names_both_forms() {
        for refusal in [
            Refusal::Untold,
            Refusal::NoFolder,
            Refusal::HomeFolder,
            Refusal::NoLimit,
            Refusal::MineWithLimit,
        ] {
            let line = format!("{}; {HOW}", refusal.why());
            assert!(!line.contains('\n') && !line.contains("  "), "{line}");
            assert!(line.contains(&format!("{DATA}={MINE} ")), "{line}");
            assert!(line.contains(&format!("{DATA}=<")), "{line}");
            assert!(line.contains(&format!("{TIME_LIMIT}=<")), "{line}");
        }
    }

    /// Only the app itself, opened by launchd. A script in Terminal has Terminal's name for the
    /// service, and one whose own parent has gone has launchd as its parent too.
    #[test]
    fn only_an_app_that_macos_opened_is_answered_with_a_window() {
        let app = "com.quasar.photon.gpui";
        let own = Some("application.com.quasar.photon.gpui.dev.1400.1401.D7");
        assert!(by_launch_services(own, 1, app));
        assert!(!by_launch_services(own, 400, app));
        for service in [
            None,
            Some("0"),
            Some("com.quasar.photon.gpui.dev"),
            Some("application.com.apple.Terminal.1400.1401"),
            Some("application.com.quasar.photon.gpui2.1400"),
        ] {
            assert!(!by_launch_services(service, 1, app), "{service:?}");
        }
    }
}
