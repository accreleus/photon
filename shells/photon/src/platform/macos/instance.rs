//! Which Photon takes a launch asked for on the command line: the one already running, the one
//! that is just starting, or this process (`docs/design/frontend-integration.md`, "Photon already
//! running").

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2_app_kit::NSRunningApplication;
use objc2_foundation::{NSBundle, NSString};

use crate::launch_link::LaunchRequest;
use crate::platform::app_dirs;
use crate::platform::start_lock::{self, Held, StartLock, Turn};

/// How long to wait for another Photon that is still starting, or quitting: longer than quitting
/// may take (`local_jobs::QuitBudget::MACOS`).
const WAIT_MAX: Duration = Duration::from_secs(20);
const LOOK_EVERY: Duration = Duration::from_millis(50);

/// What this process does.
#[derive(Debug)]
pub enum Start {
    /// It starts. It keeps the lock, when it has it, until it exits, and says from when to when it
    /// can be given a request ([`StartLock::ready`], [`StartLock::closing`]).
    Here(Option<StartLock>),
    /// Another Photon has the request.
    HandedOver,
    /// Another Photon is there and could not be given it.
    Failed,
}

/// Decide it for a process started for `request`. Called before this process has a window: it
/// blocks while another Photon is starting or quitting, and until `open` has answered. Without a request it
/// never waits, and never keeps this Photon from starting.
pub fn start(request: Option<LaunchRequest>) -> Start {
    // An unbundled build has no id to find another one by.
    let Some(bundle_id) = NSBundle::mainBundle().bundleIdentifier() else {
        return Start::Here(None);
    };
    let directory = match app_dirs::config_dir(&crate::storage::naming()) {
        Ok(directory) => directory,
        Err(error) => {
            crate::log_line!("photon: no start-up lock: {error}");
            return request.map_or(Start::Here(None), |request| {
                give_to_running(&bundle_id, request, None)
            });
        }
    };
    let Some(request) = request else {
        return Start::Here(match start_lock::take(&directory) {
            Ok(Held::Here(lock)) => Some(lock),
            Ok(Held::There(_)) => None,
            Err(error) => {
                crate::log_line!("photon: no start-up lock: {error}");
                None
            }
        });
    };
    let since = Instant::now();
    let turn = start_lock::take_turn(
        &directory,
        |pid| {
            let pid = i32::try_from(pid).ok()?;
            let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
            // The id may be another program's by now.
            let ours = app.bundleIdentifier().is_some_and(|id| id == bundle_id);
            // `open` goes by the bundle's path, so it could reach another process than this one.
            ours.then(|| may_ask_another() && give(&app, request))
        },
        || {
            std::thread::sleep(LOOK_EVERY);
            since.elapsed() < WAIT_MAX
        },
    );
    match turn {
        // One that runs without the lock: started beside another that has gone since, or older
        // than the lock.
        Turn::Start(lock) => give_to_running(&bundle_id, request, lock),
        Turn::HandedOver => Start::HandedOver,
        Turn::Failed => Start::Failed,
    }
}

/// Give `request` to another Photon that is up, else start here with `lock`.
fn give_to_running(bundle_id: &NSString, request: LaunchRequest, lock: Option<StartLock>) -> Start {
    let own = i32::try_from(std::process::id()).unwrap_or(-1);
    let running = || -> Option<Retained<NSRunningApplication>> {
        NSRunningApplication::runningApplicationsWithBundleIdentifier(bundle_id)
            .iter()
            // Not one that is still deciding this itself.
            .find(|app| {
                app.processIdentifier() != own && !app.isTerminated() && app.isFinishedLaunching()
            })
    };
    match beside(running) {
        None => Start::Here(lock),
        Some(app) if give(&app, request) => Start::HandedOver,
        Some(_) => Start::Failed,
    }
}

/// Whether this process may give its request to another Photon. Not a debug build with a folder in
/// place of the person's own data: one with the same bundle id, or started from the same bundle, may
/// be the person's, with their servers.
fn may_ask_another() -> bool {
    #[cfg(debug_assertions)]
    let own_folder = crate::platform::whose_data::folder().is_some();
    #[cfg(not(debug_assertions))]
    let own_folder = false;
    !own_folder
}

/// The Photon that `running` finds beside this one, looked for only when this one may ask it.
pub fn beside<T>(running: impl FnOnce() -> Option<T>) -> Option<T> {
    may_ask_another().then(running).flatten()
}

/// Give `request` to `app`, as the link macOS would deliver to it. Blocks until `open` has
/// answered.
fn give(app: &NSRunningApplication, request: LaunchRequest) -> bool {
    // Its own bundle by path: another copy of Photon may have the same id.
    let Some(path) = app.bundleURL().and_then(|url| url.path()) else {
        return false;
    };
    Command::new("/usr/bin/open")
        .arg("-a")
        .arg(path.to_string())
        .arg(request.link())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;

    /// A Photon that is quitting is waited for until it has gone.
    #[test]
    fn a_quitting_photon_is_outwaited() {
        let quit = crate::local_jobs::QuitBudget::MACOS;
        assert!(super::WAIT_MAX > quit.storage + quit.sessions);
    }

    /// This process has no folder of its own; `tests/whose_data.rs` asks one that has.
    #[test]
    fn a_photon_on_the_persons_own_data_looks_for_another() {
        assert_eq!(super::beside(|| Some(7)), Some(7));
    }

    /// Only a release bundle claims `photon://`: a dev or e2e build beside it must not compete
    /// for its links. Runs what `photon-macos-app.sh` runs, on a copy of the real plist.
    #[test]
    fn only_a_release_bundle_claims_the_scheme() {
        let shell = Path::new(env!("CARGO_MANIFEST_DIR"));
        let script = shell.join("../../scripts/lib/macos-url-scheme.sh");
        for (mode, claims) in [("release", true), ("dev", false)] {
            let plist = std::env::temp_dir().join(format!("photon-{}.plist", uuid::Uuid::new_v4()));
            std::fs::copy(shell.join("macos/Info.plist"), &plist).unwrap();
            let ran = Command::new("bash")
                .args(["-euc", "source \"$1\"; url_scheme_for \"$2\" \"$3\"", "_"])
                .args([script.as_os_str(), mode.as_ref(), plist.as_os_str()])
                .status()
                .unwrap();
            assert!(ran.success(), "{mode}");
            let text = std::fs::read_to_string(&plist).unwrap();
            std::fs::remove_file(&plist).unwrap();
            assert_eq!(text.contains("CFBundleURLSchemes"), claims, "{mode}");
        }
        let build = include_str!("../../../../../scripts/build/photon-macos-app.sh");
        assert!(
            build.contains("url_scheme_for \"$MODE\""),
            "the build runs it"
        );
    }
}
