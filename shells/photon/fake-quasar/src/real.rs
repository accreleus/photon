//! The real catalogue (`fake-quasar --real`): the list and artwork `fake-quasar-sgdb` keeps in the
//! local dev cache, read back for the catalogue mode. Dev only, on the owner's machine: real
//! names and art are never committed, bundled or put in a committed snapshot, and the tests and
//! offline gates use the generated catalogue.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::artwork::ArtKind;
use crate::genart::Format;
use crate::sgdb::{crop_name, Fetcher};

/// One cached crop.
#[derive(Debug, Clone, PartialEq)]
pub struct RealArt {
    pub kind: ArtKind,
    pub path: PathBuf,
    /// The bytes' SHA-256, from the manifest: the served name, content-addressed as Quasar's are.
    pub sha256: String,
    pub format: Format,
}

/// One cached title.
#[derive(Debug, Clone, PartialEq)]
pub struct RealApp {
    pub appid: u64,
    pub name: String,
    /// `{genres, developer, publisher, release_date, controller_support}` when fetched.
    pub details: Option<Value>,
    pub art: Vec<RealArt>,
}

/// The cache's list, most popular first, with each title's crops (none for a title whose art was
/// not fetched yet). `Err` when there is no list.
pub fn load(cache: &Path) -> Result<Vec<RealApp>, String> {
    let list = Fetcher::cached_list(cache);
    if list.is_empty() {
        return Err(format!(
            "no real catalogue in {}; run scripts/dev/fetch-sgdb-art.sh first",
            cache.display()
        ));
    }
    Ok(list
        .into_iter()
        .map(|app| {
            let dir = cache.join(app.appid.to_string());
            let manifest = std::fs::read_to_string(dir.join("manifest.json"))
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .unwrap_or(Value::Null);
            let art = [ArtKind::Cover, ArtKind::Hero, ArtKind::Logo, ArtKind::Icon]
                .into_iter()
                .filter_map(|kind| {
                    let entry = &manifest[crop_name(kind)];
                    let file = entry["file"].as_str()?;
                    let sha256 = entry["sha256"].as_str()?;
                    // Only a plain file name and a well-formed hash: the manifest is data.
                    let plain = !file.contains(['/', '\\']) && !file.starts_with('.');
                    let hex = sha256.len() == 64
                        && sha256
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
                    let format = match file.rsplit('.').next()? {
                        "jpg" => Format::Jpeg,
                        "png" => Format::Png,
                        "webp" => Format::Webp,
                        _ => return None,
                    };
                    let path = dir.join(file);
                    (plain && hex && path.is_file()).then(|| RealArt {
                        kind,
                        path,
                        sha256: sha256.to_owned(),
                        format,
                    })
                })
                .collect();
            RealApp {
                appid: app.appid,
                name: app.name,
                details: app.details,
                art,
            }
        })
        .collect())
}
