//! A debug build that is not told whose data to use ends before it touches anything
//! (`platform::whose_data`), and one that is given a folder stays in it, without the keychain and
//! for a limited time.
//!
//! "Before it touches anything" is measured, not read from the code: the start runs in a sandbox that
//! kills the process (SIGKILL) as soon as it reads anything below the account's home folder or its own
//! `HOME`, writes a file anywhere, connects, starts another process, or asks for the keychain, the window
//! server, the clipboard or the settings service. A refused start ends by itself with status 2, so it did
//! none of that.
//! `the_sandbox_kills_what_it_is_there_for` is the control.
//!
//! What the sandbox lets through: the binary's own folder, and that the folders above it are there;
//! `~/.CFUserTextEncoding`, which macOS itself reads in every program that links CoreFoundation, before
//! `main`; and a socket that is made and never connected or bound.
//!
//! No window can open here. Every start of the app has `--probe-media-runtime`, which ends without
//! one, or is in the sandbox that kills it when it asks for the window server. Nothing here sets
//! `PHOTON_DATA` to a person's own data.
#![cfg(all(photon_macos, debug_assertions))]
#![allow(clippy::print_stderr)]

use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use photon::platform::whose_data;
use photon::storage::FileListStore;
use quasar_client_core::storage::{
    BuildFlavor, ListStore as _, SecretVault as _, VaultItem, VaultNaming, PHOTON_APP_ID,
};

const APP: &str = env!("CARGO_BIN_EXE_photon");
/// The part that a child of this test binary plays ([`child`]).
const PART: &str = "PHOTON_WHOSE_DATA_PART";
const KILLED: Option<i32> = Some(libc::SIGKILL);

/// A folder of this test's own, gone with it.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        let folder = std::env::temp_dir().join(format!("photon-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&folder).unwrap();
        Folder(folder.canonicalize().unwrap())
    }

    /// Everything below it, by its path in it.
    fn files(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut open = vec![self.0.clone()];
        while let Some(folder) = open.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    open.push(path.clone());
                }
                found.push(path.strip_prefix(&self.0).unwrap().to_owned());
            }
        }
        found
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The account's home folder, whatever `HOME` says here.
fn account_home() -> &'static Path {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        // SAFETY: the entry is copied at once, and nothing else in this binary asks for one.
        let home = unsafe {
            let entry = libc::getpwuid(libc::getuid());
            assert!(!entry.is_null(), "this account has no entry");
            std::ffi::CStr::from_ptr((*entry).pw_dir).to_owned()
        };
        PathBuf::from(home.into_string().unwrap())
            .canonicalize()
            .unwrap()
    })
}

/// The rules, for a process whose `HOME` is `home`. `own`: it may read and write in there.
fn rules(home: &Path, own: bool) -> String {
    let quoted = |path: &Path| {
        let path = path.to_str().unwrap();
        assert!(!path.contains(['"', '\\']), "{path}");
        format!("\"{path}\"")
    };
    let binaries = Path::new(APP).parent().unwrap().canonicalize().unwrap();
    let above: String = binaries
        .ancestors()
        .map(|folder| format!("(literal {})", quoted(folder)))
        .collect();
    let account = account_home();
    let mut rules = format!(
        r##"(version 1)
(allow default)
(deny file-read* (subpath {account}) (subpath {home}) (with send-signal SIGKILL))
(allow file-read* (subpath {binaries}) (literal {encoding}))
(allow file-read-metadata {above})
(deny file-write* (subpath "/") (with send-signal SIGKILL))
(allow file-write* (literal "/dev/null") (literal "/dev/dtracehelper"))
(deny network* (with send-signal SIGKILL))
(deny process-fork (with send-signal SIGKILL))
(deny mach-lookup
  (global-name "com.apple.SecurityServer")
  (global-name-regex #"^com\.apple\.(sec|trustd|windowserver|pasteboard|cfprefsd|coreservices|CoreServices)")
  (with send-signal SIGKILL))
"##,
        account = quoted(account),
        home = quoted(home),
        binaries = quoted(&binaries),
        encoding = quoted(&account.join(".CFUserTextEncoding")),
    );
    if own {
        // The guard also compares the folder with the account's home folder, by its number.
        rules += &format!(
            "(allow file-read* file-write* (subpath {home}))\n\
             (allow file-read-metadata (literal {account}))\n",
            home = quoted(home),
            account = quoted(account),
        );
    }
    rules
}

/// `program` in the sandbox, told nothing but `HOME` and `more`.
fn sandboxed(program: &Path, home: &Path, own: bool, more: &[(&str, &str)]) -> Command {
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command
        .arg("-p")
        .arg(rules(home, own))
        .arg(program)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .envs(more.iter().copied())
        .current_dir("/");
    command
}

/// Run it to its end, for a minute at most.
fn finish(command: &mut Command) -> Output {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let limit = Instant::now() + Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > limit {
            let _ = child.kill();
            let _ = child.wait();
            panic!("a child did not end within a minute");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(
        !said.contains("sandbox_apply"),
        "macOS puts no sandbox inside another: run this test outside of yours ({said})"
    );
    output
}

/// This test binary again, playing `part`.
fn play(part: &str, home: &Path, own: bool, more: &[(&str, &str)]) -> Output {
    finish(&mut playing(part, home, own, more))
}

fn playing(part: &str, home: &Path, own: bool, more: &[(&str, &str)]) -> Command {
    let mut env = vec![(PART, part)];
    env.extend_from_slice(more);
    let this = std::env::current_exe().unwrap().canonicalize().unwrap();
    let mut command = sandboxed(&this, home, own, &env);
    command.args(["--exact", "child", "--nocapture", "--test-threads=1"]);
    command
}

#[test]
fn a_start_that_is_told_nothing_ends_before_it_touches_anything() {
    let home = Folder::new();
    // Told nothing, told half, and with an argument that the app does not know and leaves alone.
    let half = &[("PHOTON_TIME_LIMIT_S", "20")][..];
    for (told, args) in [
        (&[][..], &["--probe-media-runtime"][..]),
        (half, &["--probe-media-runtime"]),
        (&[], &["-ApplePersistenceIgnoreState", "YES"]),
        (&[], &[]),
    ] {
        let app = &mut sandboxed(Path::new(APP), &home.0, false, told);
        let output = finish(app.args(args));
        let said = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?} {said}");
        assert_eq!(
            said,
            "photon: not started: nobody said whose data to use; set PHOTON_DATA=mine to use your \
             own data (a person only), or PHOTON_DATA=<a folder made for this run> \
             PHOTON_TIME_LIMIT_S=<seconds> for a test or a script\n"
        );
        assert!(output.stdout.is_empty());
        eprintln!("whose data: refused in the sandbox: {args:?}: status 2, said: {said}");
    }
    assert_eq!(home.files(), Vec::<PathBuf>::new());
}

/// What everybody types first: the answer, in the same sandbox, with no question about the data.
#[test]
fn the_version_is_said_and_nothing_is_touched() {
    let home = Folder::new();
    let output = finish(sandboxed(Path::new(APP), &home.0, false, &[]).arg("--version"));
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let said = String::from_utf8(output.stdout).unwrap();
    let version = quasar_client_core::CLIENT_BUILD_VERSION;
    assert_eq!(said, format!("photon {version}\n"));
    assert!(output.stderr.is_empty());
    assert_eq!(home.files(), Vec::<PathBuf>::new());
}

/// One line that names it, in the same sandbox, and no question about the data.
#[test]
fn an_unknown_argument_ends_it_before_it_touches_anything() {
    let home = Folder::new();
    let knows = "it knows --launch <app-id> [--server <saved-server-id>], --launch-file <path>, \
                 and --version alone";
    for (args, what) in [
        (&["--no-such-argument"][..], "--no-such-argument"),
        (&["--token=secret"], "--token"),
        (&["--probe-media-runtime", "secret"], "number 2"),
    ] {
        let output = finish(sandboxed(Path::new(APP), &home.0, false, &[]).args(args));
        assert_eq!(output.status.code(), Some(2), "{args:?} {output:?}");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            format!("photon: not started: unknown argument: {what}; {knows}\n")
        );
        assert!(output.stdout.is_empty());
    }
    assert_eq!(home.files(), Vec::<PathBuf>::new());
}

/// An app that `open` started prints to nobody, so the line is in macOS's log as well: word for word,
/// without the value, and from inside the same sandbox.
#[test]
fn an_unknown_argument_is_in_the_systems_log() {
    let home = Folder::new();
    // A name that no other run has: small letters only, or it would be called by its place.
    let once: String = uuid::Uuid::new_v4()
        .simple()
        .to_string()
        .bytes()
        .take(24)
        .map(|b| char::from(b'a' + (b % 16)))
        .collect();
    let app = &mut sandboxed(Path::new(APP), &home.0, false, &[]);
    let output = finish(app.arg(format!("--{once}=secret")));
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(
        said.contains(&format!("unknown argument: --{once};")),
        "{said}"
    );
    let limit = Instant::now() + Duration::from_secs(40);
    let logged = loop {
        let log = finish(
            Command::new("/usr/bin/log")
                .args(["show", "--last", "2m", "--style", "compact", "--predicate"])
                .arg(format!(
                    "process == \"photon\" AND eventMessage CONTAINS \"{once}\""
                )),
        );
        assert!(
            log.status.success(),
            "`log show` needs an administrator's account: {log:?}"
        );
        let found = String::from_utf8_lossy(&log.stdout).into_owned();
        // The whole line: `log` also repeats what it was asked for.
        if found.contains(said.trim_end()) {
            break found;
        }
        assert!(Instant::now() < limit, "not in the log: {found}");
        std::thread::sleep(Duration::from_millis(500));
    };
    assert!(!logged.contains("secret"), "{logged}");
    assert_eq!(home.files(), Vec::<PathBuf>::new());
}

/// Without this, the tests above would also pass in a sandbox that stops nothing.
#[test]
fn the_sandbox_kills_what_it_is_there_for() {
    let home = Folder::new();
    let alone = play("nothing", &home.0, false, &[]);
    assert!(alone.status.success(), "{alone:?}");
    for part in ["home", "write", "connect", "keychain", "window"] {
        let output = play(part, &home.0, false, &[]);
        assert_eq!(output.status.signal(), KILLED, "{part}: {output:?}");
        eprintln!("whose data: the sandbox kills: {part}");
    }
    // And the app itself, once it goes on: all that the guard does is allowed here, so what ends it
    // is the first thing that it does outside its folder after that.
    let folder = home.0.to_str().unwrap();
    let told = [("PHOTON_DATA", folder), ("PHOTON_TIME_LIMIT_S", "50")];
    let app = &mut sandboxed(Path::new(APP), &home.0, true, &told);
    let output = finish(app.arg("--probe-media-runtime"));
    let said = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.signal(), KILLED, "{:?} {said}", output.status);
    eprintln!("whose data: the sandbox kills: the app, once it goes on");
}

/// The server list goes into the folder, and the device key into memory: the sandbox kills a process
/// that asks for the keychain, or reads or writes elsewhere.
#[test]
fn a_folder_holds_the_data_and_the_keychain_is_not_asked() {
    let (folder, elsewhere) = (Folder::new(), Folder::new());
    let told = [
        ("PHOTON_DATA", folder.0.to_str().unwrap()),
        ("PHOTON_TIME_LIMIT_S", "50"),
        ("HOME", elsewhere.0.to_str().unwrap()),
    ];
    let output = play("store", &folder.0, true, &told);
    assert!(output.status.success(), "{output:?}");
    let list = Path::new("Library/Application Support/com.quasar.photon.gpui.dev/servers.json");
    let files = folder.files();
    assert!(files.iter().any(|file| file == list), "{files:?}");
    assert_eq!(elsewhere.files(), Vec::<PathBuf>::new());
}

#[test]
fn the_time_limit_ends_a_process_that_hangs() {
    let folder = Folder::new();
    let told = [
        ("PHOTON_DATA", folder.0.to_str().unwrap()),
        ("PHOTON_TIME_LIMIT_S", "1"),
    ];
    // Also under a parent that ignores the signal, or blocks it: the child begins with that.
    for part in ["as it is", "ignored", "blocked"] {
        let mut hang = playing("hang", &folder.0, true, &told);
        // SAFETY: plain calls on a signal set of this frame, in the child before it becomes the
        // sandbox's program; nothing in them takes a lock or memory.
        unsafe {
            hang.pre_exec(move || {
                if part == "ignored" {
                    libc::signal(libc::SIGALRM, libc::SIG_IGN);
                }
                if part == "blocked" {
                    let mut alarm = std::mem::zeroed::<libc::sigset_t>();
                    libc::sigemptyset(&mut alarm);
                    libc::sigaddset(&mut alarm, libc::SIGALRM);
                    libc::sigprocmask(libc::SIG_BLOCK, &alarm, std::ptr::null_mut());
                }
                Ok(())
            });
        }
        let output = finish(&mut hang);
        assert_eq!(
            output.status.signal(),
            Some(libc::SIGALRM),
            "{part}: {output:?}"
        );
    }
}

/// Ask which display is the main one: the window server knows. It opens nothing.
fn ask_the_window_server() {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGMainDisplayID() -> u32;
    }
    // SAFETY: no arguments and no state of ours.
    unsafe { CGMainDisplayID() };
}

fn store() {
    whose_data::settle();
    let storage = photon::storage::open().unwrap();
    let key = storage.device_key().unwrap();
    assert_eq!(storage.device_key().unwrap(), key);
    let app = VaultNaming::new(PHOTON_APP_ID, BuildFlavor::Development);
    let list = FileListStore::in_app_dir(&app).unwrap();
    list.write(b"[]").unwrap();
    // A game asked for on the command line goes to no Photon outside the folder.
    let looked = || -> Option<()> { panic!("it looked for another Photon") };
    assert_eq!(photon::platform::macos::instance::beside(looked), None);
}

/// Not a test of its own: what the others start, one part each. Without a part it does nothing.
#[test]
fn child() {
    let Ok(part) = std::env::var(PART) else {
        return;
    };
    match part.as_str() {
        "nothing" => {}
        "home" => drop(std::fs::read_dir(account_home())),
        "write" => drop(std::fs::write(
            std::env::temp_dir().join(uuid::Uuid::new_v4().to_string()),
            "",
        )),
        "connect" => drop(std::net::TcpStream::connect(("127.0.0.1", 9))),
        "keychain" => {
            // An app that nobody has: were the sandbox to let it through, it would find nothing.
            let nobody = VaultNaming::new(
                "com.quasar.photon.gpui.whose-data-test",
                BuildFlavor::Development,
            );
            let _ = photon::platform::secure_vault(nobody).get(VaultItem::DeviceKey);
        }
        "window" => ask_the_window_server(),
        "store" => store(),
        "hang" => {
            whose_data::settle();
            std::thread::sleep(Duration::from_secs(50));
        }
        part => panic!("no such part: {part}"),
    }
}
