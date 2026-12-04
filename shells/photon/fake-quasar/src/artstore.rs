//! The catalogue's artwork on disk: each image drawn the first time a client asks for it, then
//! read back. A 5000-app catalogue has about 18 000 originals (several GB at full weight); only
//! what a client actually fetches is ever drawn.
//!
//! Files are `<name>` for an original and `<hash>-w<w>.<jpg|png>` for a `?w=` copy, written to a
//! temporary name and renamed, so two requests drawing the same image at once both end with a
//! whole file. Names differ between seeds, so one directory serves every catalogue.
//!
//! The directory is capped (`--art-cache-max-mb`, default [`DEFAULT_MAX_MB`]): past the cap the
//! least recently used files go until it is under nine tenths of it. A start removes the
//! temporary files a killed run left.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use crate::catalogue::ArtSource;
use crate::genart::{self, Format, GenArt};

/// The default directory: `fake-quasar-art` in the system's temporary directory.
pub fn default_dir() -> PathBuf {
    std::env::temp_dir().join("fake-quasar-art")
}

/// The default cap on the directory, in MiB.
pub const DEFAULT_MAX_MB: u64 = 2048;

/// What the directory holds: each file's size and when it was last used, and the total.
#[derive(Debug, Default)]
struct Index {
    files: HashMap<String, (u64, u64)>,
    total: u64,
    tick: u64,
}

#[derive(Debug, Clone)]
pub struct ArtStore {
    dir: PathBuf,
    cap: u64,
    index: Arc<Mutex<Index>>,
}

impl ArtStore {
    /// A store in `dir` capped at `max_mb` MiB. Sweeps the temporary files a killed run left and
    /// indexes the rest, oldest first by modification time.
    pub fn new(dir: PathBuf, max_mb: u64) -> ArtStore {
        let mut found = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') && name.ends_with(".tmp") {
                    let _ = std::fs::remove_file(entry.path());
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                if meta.is_file() {
                    let modified = meta.modified().ok();
                    found.push((modified, name, meta.len()));
                }
            }
        }
        found.sort();
        let mut index = Index::default();
        for (_, name, size) in found {
            index.tick += 1;
            index.total += size;
            index.files.insert(name, (size, index.tick));
        }
        let store = ArtStore {
            dir,
            cap: max_mb.saturating_mul(1024 * 1024),
            index: Arc::new(Mutex::new(index)),
        };
        store.evict();
        store
    }

    /// Bytes in the directory, as indexed.
    pub fn total_bytes(&self) -> u64 {
        self.index().total
    }

    fn index(&self) -> std::sync::MutexGuard<'_, Index> {
        self.index.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `file` was just read.
    fn touch(&self, file: &str) {
        let mut index = self.index();
        index.tick += 1;
        let tick = index.tick;
        if let Some(entry) = index.files.get_mut(file) {
            entry.1 = tick;
        }
    }

    /// `file` was just written with `size` bytes: index it, then keep under the cap.
    fn added(&self, file: &str, size: u64) {
        {
            let mut index = self.index();
            index.tick += 1;
            let tick = index.tick;
            if let Some((old, _)) = index.files.insert(file.to_owned(), (size, tick)) {
                index.total -= old;
            }
            index.total += size;
        }
        self.evict();
    }

    /// Past the cap, remove the least recently used files until under nine tenths of it.
    fn evict(&self) {
        let mut index = self.index();
        if index.total <= self.cap {
            return;
        }
        let mut order: Vec<(u64, String, u64)> = index
            .files
            .iter()
            .map(|(name, (size, tick))| (*tick, name.clone(), *size))
            .collect();
        order.sort();
        let target = self.cap / 10 * 9;
        for (_, name, size) in order {
            if index.total <= target {
                break;
            }
            let _ = std::fs::remove_file(self.dir.join(&name));
            index.files.remove(&name);
            index.total -= size;
        }
    }

    /// Read `file` from the directory, noting the use.
    fn read(&self, file: &str) -> io::Result<Vec<u8>> {
        let bytes = std::fs::read(self.dir.join(file))?;
        self.touch(file);
        Ok(bytes)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The bytes for `name` (an original, `<sha256>.<ext>`) at `w`, and their type: the original
    /// when the contract says so, else a smaller copy (JPEG when opaque, PNG with transparency).
    pub fn get(
        &self,
        name: &str,
        source: &ArtSource,
        w: Option<u32>,
    ) -> io::Result<(Vec<u8>, Format)> {
        match source {
            ArtSource::Generated(art) => self.generated(name, art, w),
            ArtSource::File { path, format, .. } => self.file(name, path, *format, w),
        }
    }

    fn generated(&self, name: &str, art: &GenArt, w: Option<u32>) -> io::Result<(Vec<u8>, Format)> {
        let scaled = w
            .and_then(|w| genart::scaled_size(genart::original_size(art), w).map(|size| (w, size)));
        let Some((w, size)) = scaled else {
            let bytes = self.cached(name, || genart::render_original(art))?;
            return Ok((bytes, art.format));
        };
        let hash = name.split_once('.').map_or(name, |(hash, _)| hash);
        let copy_type = if art.kind == crate::artwork::ArtKind::Logo {
            Format::Png
        } else {
            Format::Jpeg
        };
        let copy_name = format!("{hash}-w{w}.{}", copy_type.extension());
        let bytes = self.cached(&copy_name, || genart::render_scaled(art, size).0)?;
        // A copy is never larger than the original (the contract): when it would be, the original.
        if let Ok(meta) = std::fs::metadata(self.dir.join(name)) {
            if bytes.len() as u64 >= meta.len() {
                return Ok((self.read(name)?, art.format));
            }
        }
        Ok((bytes, copy_type))
    }

    /// A real crop from the local cache: the file itself, or a resized copy kept in this store.
    fn file(
        &self,
        name: &str,
        path: &Path,
        format: Format,
        w: Option<u32>,
    ) -> io::Result<(Vec<u8>, Format)> {
        let original = || -> io::Result<(Vec<u8>, Format)> { Ok((std::fs::read(path)?, format)) };
        let Some(w) = w else {
            return original();
        };
        let hash = name.split_once('.').map_or(name, |(hash, _)| hash);
        for copy_type in [Format::Jpeg, Format::Png] {
            let copy = format!("{hash}-w{w}.{}", copy_type.extension());
            if let Ok(bytes) = self.read(&copy) {
                return Ok((bytes, copy_type));
            }
        }
        // The original stands in when it is already small enough, recorded as an empty marker.
        let marker = self.dir.join(format!("{hash}-w{w}.original"));
        if marker.is_file() {
            self.touch(&format!("{hash}-w{w}.original"));
            return original();
        }
        let invalid = |error: image::ImageError| io::Error::new(io::ErrorKind::InvalidData, error);
        let decoded = image::ImageReader::open(path)?
            .with_guessed_format()?
            .decode()
            .map_err(invalid)?;
        let size = genart::scaled_size((decoded.width(), decoded.height()), w);
        let original_len = std::fs::metadata(path)?.len();
        let made = size.map(|(width, height)| {
            let resized =
                decoded.resize_exact(width, height, image::imageops::FilterType::Triangle);
            let rgba = resized.to_rgba8();
            if rgba.pixels().any(|pixel| pixel.0[3] < 255) {
                (
                    genart::encode(Format::Png, width, height, true, rgba.as_raw()),
                    Format::Png,
                )
            } else {
                let rgb = resized.to_rgb8();
                (
                    genart::encode(Format::Jpeg, width, height, false, rgb.as_raw()),
                    Format::Jpeg,
                )
            }
        });
        std::fs::create_dir_all(&self.dir)?;
        match made {
            Some((bytes, copy_type)) if (bytes.len() as u64) < original_len => {
                let copy = format!("{hash}-w{w}.{}", copy_type.extension());
                self.cached(&copy, || bytes.clone())?;
                Ok((bytes, copy_type))
            }
            _ => {
                std::fs::write(&marker, b"")?;
                self.added(&format!("{hash}-w{w}.original"), 0);
                original()
            }
        }
    }

    fn cached(&self, file: &str, draw: impl FnOnce() -> Vec<u8>) -> io::Result<Vec<u8>> {
        let path = self.dir.join(file);
        if let Ok(bytes) = self.read(file) {
            if !bytes.is_empty() {
                return Ok(bytes);
            }
        }
        let bytes = draw();
        std::fs::create_dir_all(&self.dir)?;
        let temp = self.dir.join(format!(
            ".{file}.{}.{:?}.tmp",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::write(&temp, &bytes)?;
        std::fs::rename(&temp, &path)?;
        self.added(file, bytes.len() as u64);
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artwork::ArtKind;

    #[test]
    fn the_cache_sweeps_leftovers_and_evicts_the_least_recently_used() {
        let dir = std::env::temp_dir().join(format!("fake-quasar-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".left.123.ThreadId(2).tmp"), b"half").unwrap();
        // A 1 MiB cap and about 400 KB covers: the third pushes the first out.
        let store = ArtStore::new(dir.clone(), 1);
        assert!(!dir.join(".left.123.ThreadId(2).tmp").exists(), "swept");
        let art = |seed| GenArt {
            kind: ArtKind::Cover,
            format: Format::Png,
            seed,
            title: "X".into(),
        };
        let names: Vec<String> = (0..6).map(|i| format!("{:064x}.png", i)).collect();
        for (i, name) in names.iter().enumerate() {
            store
                .get(name, &ArtSource::Generated(art(i as u64)), None)
                .unwrap();
            // The first is used again each time: the most recent, so it stays.
            store
                .get(&names[0], &ArtSource::Generated(art(0)), None)
                .unwrap();
        }
        assert!(
            store.total_bytes() <= 1024 * 1024,
            "{}",
            store.total_bytes()
        );
        assert!(dir.join(&names[0]).exists(), "the most recently used stays");
        assert!(
            !dir.join(&names[1]).exists(),
            "the least recently used went"
        );
        // A new store over the same directory indexes what is there.
        assert_eq!(
            ArtStore::new(dir.clone(), 1).total_bytes(),
            store.total_bytes()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
