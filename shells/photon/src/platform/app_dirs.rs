//! Where the app keeps its files: the directory of the server list and the preferences
//! (`storage::FileListStore`, `storage::preferences_store`) and the artwork cache
//! (`storage::artwork_cache_dir`). What goes in them, and how each file is written, is
//! `storage`'s; only the place is the platform's.
//!
//! - Apple (macOS, iOS, tvOS) and the stub: `~/Library/Application Support/<app>[.dev]` and
//!   `~/Library/Caches/<app>[.dev]`, named by `VaultNaming::data_directory`. On iOS and tvOS
//!   `HOME` is the app's data container. The stub keeps the Mac's layout, so it changes nothing
//!   where it is built.
//! - Linux (`cfg(photon_linux)`): the XDG base directories, `$XDG_CONFIG_HOME/photon` (default
//!   `~/.config/photon`) for the list and the preferences, and `$XDG_CACHE_HOME/photon` (default
//!   `~/.cache/photon`) for the cache. A debug build uses `photon-dev` instead (the `.dev`
//!   flavour's separation, as on the Mac), the name `fake-quasar`'s own cache already uses.
//!   `$XDG_DATA_HOME/photon` ([`data_dir`]) holds what is the app's own data rather than the
//!   person's settings: the secret vault's file fallback (`platform::linux::vault`).
//! - Android (`cfg(photon_android)`): `photon` (`photon-dev` for a debug build) in the activity's
//!   private files and cache directories, which the host names (`platform::android`): Android sets
//!   no `HOME`, and none is read.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use quasar_client_core::storage::VaultNaming;

/// The directory of the server list and the preferences; an error when no home is known.
pub fn config_dir(naming: &VaultNaming) -> Result<PathBuf, String> {
    resolve(naming, Kind::Config, &env).ok_or_else(|| {
        if super::android() {
            "the host named no files directory".to_owned()
        } else {
            "HOME is not set".to_owned()
        }
    })
}

/// The artwork cache's parent directory (`artwork` goes inside); `None` without a home.
pub fn cache_dir(naming: &VaultNaming) -> Option<PathBuf> {
    resolve(naming, Kind::Cache, &env)
}

/// The app's own data directory (Linux: `$XDG_DATA_HOME/photon`); `None` without a home. The
/// Linux vault's file fallback is kept there.
#[cfg_attr(not(photon_linux), allow(dead_code))]
pub fn data_dir(naming: &VaultNaming) -> Option<PathBuf> {
    resolve(naming, Kind::Data, &env)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Config,
    Cache,
    Data,
}

fn env(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

/// `kind`'s directory for `naming`, reading the environment through `var`.
fn resolve(
    naming: &VaultNaming,
    kind: Kind,
    var: &dyn Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    #[cfg(photon_linux)]
    {
        xdg(naming, kind, var)
    }
    #[cfg(photon_android)]
    {
        let _ = var;
        let base = match kind {
            Kind::Config | Kind::Data => super::android::files_dir(),
            Kind::Cache => super::android::cache_dir(),
        };
        base.map(|base| base.join(xdg_name(naming)))
    }
    #[cfg(not(any(photon_linux, photon_android)))]
    {
        apple(naming, kind, var)
    }
}

/// `~/Library/Application Support/<app>[.dev]`, `~/Library/Caches/<app>[.dev]`.
#[cfg_attr(any(photon_linux, photon_android), allow(dead_code))]
fn apple(
    naming: &VaultNaming,
    kind: Kind,
    var: &dyn Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    let home = PathBuf::from(var("HOME")?);
    let base = match kind {
        Kind::Config | Kind::Data => "Library/Application Support",
        Kind::Cache => "Library/Caches",
    };
    Some(home.join(base).join(naming.data_directory()))
}

/// The XDG base directory for `kind` (an `XDG_*_HOME` that is not absolute is ignored, as the
/// specification says), then `photon` or `photon-dev`.
#[cfg_attr(not(photon_linux), allow(dead_code))]
fn xdg(
    naming: &VaultNaming,
    kind: Kind,
    var: &dyn Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    let (variable, fallback) = match kind {
        Kind::Config => ("XDG_CONFIG_HOME", ".config"),
        Kind::Cache => ("XDG_CACHE_HOME", ".cache"),
        Kind::Data => ("XDG_DATA_HOME", ".local/share"),
    };
    let base = var(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| var("HOME").map(|home| Path::new(&home).join(fallback)))?;
    Some(base.join(xdg_name(naming)))
}

/// The XDG directories' name: `photon`, or `photon-dev` for a debug build.
fn xdg_name(naming: &VaultNaming) -> &'static str {
    match naming.flavor {
        quasar_client_core::storage::BuildFlavor::Release => "photon",
        quasar_client_core::storage::BuildFlavor::Development => "photon-dev",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quasar_client_core::storage::{BuildFlavor, PHOTON_APP_ID};

    fn vars(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    const DEV: VaultNaming = VaultNaming::new(PHOTON_APP_ID, BuildFlavor::Development);
    const RELEASE: VaultNaming = VaultNaming::new(PHOTON_APP_ID, BuildFlavor::Release);

    #[test]
    fn the_apple_layout_is_application_support_and_caches() {
        let var = vars(&[("HOME", "/Users/a")]);
        assert_eq!(
            apple(&DEV, Kind::Config, &var).unwrap(),
            Path::new("/Users/a/Library/Application Support/com.quasar.photon.gpui.dev")
        );
        assert_eq!(
            apple(&RELEASE, Kind::Cache, &var).unwrap(),
            Path::new("/Users/a/Library/Caches/com.quasar.photon.gpui")
        );
        assert_eq!(apple(&DEV, Kind::Config, &vars(&[])), None);
    }

    #[test]
    fn linux_follows_the_xdg_base_directories() {
        let set = vars(&[
            ("HOME", "/home/a"),
            ("XDG_CONFIG_HOME", "/cfg"),
            ("XDG_CACHE_HOME", "/cache"),
            ("XDG_DATA_HOME", "/data"),
        ]);
        assert_eq!(
            xdg(&RELEASE, Kind::Config, &set).unwrap(),
            Path::new("/cfg/photon")
        );
        assert_eq!(
            xdg(&DEV, Kind::Cache, &set).unwrap(),
            Path::new("/cache/photon-dev")
        );
        assert_eq!(
            xdg(&DEV, Kind::Data, &set).unwrap(),
            Path::new("/data/photon-dev")
        );
        // Unset, or not absolute: the specification's defaults under HOME.
        let defaults = vars(&[("HOME", "/home/a"), ("XDG_CONFIG_HOME", "relative")]);
        assert_eq!(
            xdg(&DEV, Kind::Config, &defaults).unwrap(),
            Path::new("/home/a/.config/photon-dev")
        );
        assert_eq!(
            xdg(&RELEASE, Kind::Cache, &defaults).unwrap(),
            Path::new("/home/a/.cache/photon")
        );
        assert_eq!(
            xdg(&RELEASE, Kind::Data, &defaults).unwrap(),
            Path::new("/home/a/.local/share/photon")
        );
        assert_eq!(xdg(&DEV, Kind::Config, &vars(&[])), None);
    }
}
