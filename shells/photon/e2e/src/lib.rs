//! `photon-e2e`: the Photon scenario runner (README). A supervisor starts the app (and, offline,
//! the fake control plane), runs the plan in a worker process that drives the app through its
//! automation driver, always ends the session it started, and writes a run bundle in quasar's
//! format 1.

pub mod builds;
pub mod bundle;
pub mod creds;
pub mod http;
pub mod pilot;
pub mod plan;
pub mod resources;
pub mod scrub;
pub mod supervisor;
pub mod timings;
pub mod worker;

use std::path::{Path, PathBuf};

use serde_json::Value;

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// Write `value` as pretty JSON with a trailing newline.
pub fn write_json(path: &Path, value: &Value) -> std::io::Result<()> {
    let mut text = serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".into());
    text.push('\n');
    std::fs::write(path, text)
}

/// The repository root: `PHOTON_E2E_REPO`, else where this crate was built from.
pub fn repo_root() -> PathBuf {
    let root = std::env::var_os("PHOTON_E2E_REPO")
        .filter(|root| !root.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."));
    std::fs::canonicalize(&root).unwrap_or(root)
}

/// A new private directory (`0700`, made by `mkdtemp`) under the temp directory: what the pilot
/// requires of its socket's directory.
pub fn private_dir(prefix: &str) -> std::io::Result<PathBuf> {
    use std::ffi::{CString, OsString};
    use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
    let template = std::env::temp_dir().join(format!("{prefix}-XXXXXX"));
    let template = CString::new(template.as_os_str().as_bytes())
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?;
    let raw = template.into_raw();
    // SAFETY: `raw` is a NUL-terminated buffer we own; mkdtemp rewrites the X's in place.
    let made = unsafe { libc::mkdtemp(raw) };
    // SAFETY: reclaims the buffer `into_raw` gave up, whatever mkdtemp did.
    let template = unsafe { CString::from_raw(raw) };
    if made.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    Ok(PathBuf::from(OsString::from_vec(template.into_bytes())))
}
