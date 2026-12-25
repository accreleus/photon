//! A launch asked for on the command line while another Photon runs: that one gets it
//! (`docs/design/frontend-integration.md`, "Photon already running").

use std::process::{Command, Stdio};

use objc2_app_kit::NSRunningApplication;
use objc2_foundation::NSBundle;

use crate::launch_link::LaunchRequest;

/// What came of handing a request over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandOver {
    /// No other Photon runs, or this build has no bundle to find one by.
    NotRunning,
    Done,
    Failed,
}

/// Give `request` to the running Photon, as the link macOS would deliver to it. Blocks until
/// `open` has answered; called before this process has a window.
pub fn hand_over(request: LaunchRequest) -> HandOver {
    let Some(bundle_id) = NSBundle::mainBundle().bundleIdentifier() else {
        return HandOver::NotRunning;
    };
    let own = i32::try_from(std::process::id()).unwrap_or(-1);
    let running = NSRunningApplication::runningApplicationsWithBundleIdentifier(&bundle_id);
    let Some(app) = running
        .iter()
        .find(|app| app.processIdentifier() != own && !app.isTerminated())
    else {
        return HandOver::NotRunning;
    };
    // Its own bundle by path: another copy of Photon may have the same id.
    let Some(path) = app.bundleURL().and_then(|url| url.path()) else {
        return HandOver::Failed;
    };
    let opened = Command::new("/usr/bin/open")
        .arg("-a")
        .arg(path.to_string())
        .arg(request.link())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status();
    match opened {
        Ok(status) if status.success() => HandOver::Done,
        _ => HandOver::Failed,
    }
}
