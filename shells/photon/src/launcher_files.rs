//! "Export launcher files": one small file per game, for a frontend to list and hand back to
//! Photon (`--launch-file`; `docs/design/frontend-integration.md`, "Export").
//!
//! Titles come from the server, so they are treated as hostile: whatever a title says, its file
//! is directly inside the chosen folder. Nothing is deleted, and a file there that is not one of
//! Photon's is never replaced.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Write as _};
use std::path::{Component, Path};

use quasar_client_core::storage::ServerId;
use uuid::Uuid;

use crate::launch_link::{read_launcher_file, LaunchRequest};

/// The files' extension, which a frontend lists them by.
pub const EXTENSION: &str = "photon";
/// The longest file name before its id and extension, in bytes: file systems stop at 255.
const MAX_STEM: usize = 120;

/// What an export did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Report {
    /// Files written, or already right.
    pub written: usize,
    /// Names taken by something that is not a Photon launcher file.
    pub skipped: usize,
    pub failed: usize,
}

impl Report {
    /// Every file is there.
    pub fn complete(self) -> bool {
        self.skipped == 0 && self.failed == 0
    }

    pub fn message(self) -> String {
        let mut said = match self.written {
            1 => "1 launcher file is in the folder.".to_owned(),
            n => format!("{n} launcher files are in the folder."),
        };
        if self.skipped > 0 {
            said += &format!(
                " {} left out: another file already has that name.",
                self.skipped
            );
        }
        if self.failed > 0 {
            said += &format!(" {} could not be written.", self.failed);
        }
        said
    }
}

/// A character no file name of ours has: a separator or reserved on some system, a control
/// character, or one that reorders or hides the text around it.
fn unsafe_in_a_name(c: char) -> bool {
    c.is_control()
        || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// Windows opens a device for these names, whatever the case and extension.
fn is_device_name(stem: &str) -> bool {
    let base = stem.split('.').next().unwrap_or(stem).trim_end();
    let base = base.to_ascii_uppercase();
    matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|port| {
            base.strip_prefix(port)
                .is_some_and(|n| n.len() == 1 && matches!(n.as_bytes()[0], b'1'..=b'9'))
        })
}

/// `title` as a file name without its extension: never empty, never a path.
pub fn safe_stem(title: &str) -> String {
    let clean: String = title
        .chars()
        .map(|c| match c {
            c if c.is_whitespace() => ' ',
            c if unsafe_in_a_name(c) => '_',
            c => c,
        })
        .collect();
    let mut stem = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    // A leading dot hides the file; Windows drops trailing dots and spaces.
    let edge = |c: char| c == '.' || c == ' ';
    stem = stem.trim_matches(edge).to_owned();
    if is_device_name(&stem) {
        stem.insert(0, '_');
    }
    if stem.len() > MAX_STEM {
        let end = (0..=MAX_STEM)
            .rev()
            .find(|&at| stem.is_char_boundary(at))
            .unwrap_or(0);
        stem.truncate(end);
        stem.truncate(stem.trim_end_matches(edge).len());
    }
    if stem.is_empty() {
        "app".to_owned()
    } else {
        stem
    }
}

/// The name that tells `app` from another of the same title.
fn with_id(stem: &str, app: Uuid) -> String {
    format!("{stem} ({app})")
}

/// Each app's file name without its extension, in `apps`' order. Apps whose names come out equal,
/// ignoring case, all carry their id, so no name depends on the library's order.
fn stems(apps: &[(Uuid, String)]) -> Vec<String> {
    let plain: Vec<String> = apps.iter().map(|(_, title)| safe_stem(title)).collect();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for stem in &plain {
        *seen.entry(stem.to_lowercase()).or_default() += 1;
    }
    plain
        .into_iter()
        .zip(apps)
        .map(|(stem, (id, _))| {
            if seen[&stem.to_lowercase()] > 1 {
                with_id(&stem, *id)
            } else {
                stem
            }
        })
        .collect()
}

/// What is at a file's place.
enum There {
    Nothing,
    /// A launcher file of ours, for this app.
    Ours(Uuid),
    Other,
}

fn there(path: &Path) -> There {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => There::Nothing,
        // Not through a symlink: what it points at is not in this folder.
        Ok(meta) if meta.is_file() => match read_launcher_file(path) {
            Ok(request) => There::Ours(request.app_id),
            Err(_) => There::Other,
        },
        _ => There::Other,
    }
}

/// Write a new file at `path`, failing if anything is there. One left half written goes.
fn create(path: &Path, text: &str) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(text.as_bytes()).inspect_err(|_| {
        let _ = fs::remove_file(path);
    })
}

/// Write `path`, whole or not at all, over the launcher file there.
fn replace(folder: &Path, path: &Path, text: &str) -> io::Result<()> {
    let temporary = folder.join(format!(".photon-{}.tmp", Uuid::new_v4()));
    create(&temporary, text)?;
    fs::rename(&temporary, path).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })
}

/// Write one launcher file for each of `apps` (id and title) on `server` into `folder`, which
/// must exist. Blocking: not for the UI thread.
pub fn export(folder: &Path, server: ServerId, apps: &[(Uuid, String)]) -> io::Result<Report> {
    if !fs::metadata(folder)?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    let mut apps = apps.to_vec();
    apps.sort();
    apps.dedup_by_key(|(id, _)| *id);
    let mut report = Report::default();
    let mut done: HashSet<Uuid> = HashSet::new();
    for ((app_id, _), stem) in apps.iter().zip(stems(&apps)) {
        let file = |stem: &str| folder.join(format!("{stem}.{EXTENSION}"));
        let mut path = file(&stem);
        let mut at = there(&path);
        // Two names this file system holds equal though they differ here (é as one character or
        // two): the first keeps the name.
        if matches!(at, There::Ours(other) if done.contains(&other)) {
            path = file(&with_id(&stem, *app_id));
            at = there(&path);
        }
        let inside = path.strip_prefix(folder).is_ok_and(|name| {
            matches!(
                name.components().collect::<Vec<_>>()[..],
                [Component::Normal(_)]
            )
        });
        let link = LaunchRequest {
            app_id: *app_id,
            server: Some(server),
        }
        .link();
        let text = format!("{link}\n");
        let wrote = match at {
            _ if !inside => Err(io::ErrorKind::InvalidFilename.into()),
            There::Nothing => create(&path, &text),
            There::Ours(_) => replace(folder, &path, &text),
            There::Other => {
                report.skipped += 1;
                continue;
            }
        };
        match wrote {
            Ok(()) => {
                report.written += 1;
                done.insert(*app_id);
            }
            Err(error) => {
                crate::log_line!("photon: launcher file for app {app_id} not written: {error}");
                report.failed += 1;
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Folder(PathBuf);

    impl Folder {
        /// `<temp>/<random>/games`, with the parent there to see what lands outside.
        fn new() -> Self {
            let folder = std::env::temp_dir()
                .join(format!("photon-export-{}", Uuid::new_v4()))
                .join("games");
            fs::create_dir_all(&folder).unwrap();
            Folder(folder)
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&self.0)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }

        fn read(&self, name: &str) -> String {
            fs::read_to_string(self.0.join(name)).unwrap()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(self.0.parent().unwrap());
        }
    }

    fn app(n: u128, title: &str) -> (Uuid, String) {
        (Uuid::from_u128(n), title.to_owned())
    }

    const SERVER: ServerId = Uuid::from_u128(0x5e);

    #[test]
    fn a_title_becomes_a_plain_file_name() {
        for (title, stem) in [
            ("Rally Forever", "Rally Forever"),
            ("Ōkami 大神", "Ōkami 大神"),
            ("Half/Life: 2", "Half_Life_ 2"),
            ("../../etc/passwd", "_.._etc_passwd"),
            ("..", "app"),
            (".", "app"),
            ("", "app"),
            (" \t\n ", "app"),
            ("Doom\tII", "Doom II"),
            ("/", "_"),
            ("C:\\Windows", "C__Windows"),
            (".hidden", "hidden"),
            ("Trailing. . ", "Trailing"),
            ("a\0b\u{202e}c\u{feff}d", "a_b_c_d"),
            ("nul", "_nul"),
            ("Com1.exe", "_Com1.exe"),
            ("COM10", "COM10"),
            ("Console", "Console"),
        ] {
            assert_eq!(safe_stem(title), stem, "{title:?}");
        }
        for long in ["x".repeat(5_000), "大".repeat(500), "é.".repeat(400)] {
            let stem = safe_stem(&long);
            assert!(stem.len() <= MAX_STEM && stem.len() > MAX_STEM - 4);
            assert!(with_id(&stem, SERVER).len() + EXTENSION.len() < 255);
        }
    }

    #[test]
    fn each_app_gets_a_file_that_launches_it() {
        let folder = Folder::new();
        let apps = [app(1, "Rally Forever"), app(2, "Orbital Garden")];
        let report = export(&folder.0, SERVER, &apps).unwrap();
        assert_eq!(report.message(), "2 launcher files are in the folder.");
        assert!(report.complete());
        assert_eq!(
            folder.names(),
            ["Orbital Garden.photon", "Rally Forever.photon"]
        );
        assert_eq!(
            read_launcher_file(&folder.0.join("Rally Forever.photon")),
            Ok(LaunchRequest {
                app_id: apps[0].0,
                server: Some(SERVER)
            })
        );
        // Again: the same files, nothing left over.
        assert_eq!(export(&folder.0, SERVER, &apps).unwrap(), report);
        assert_eq!(folder.names().len(), 2);
    }

    #[test]
    fn equal_names_carry_their_ids_whatever_the_order() {
        let mut apps = vec![
            app(1, "Doom"),
            app(2, "DOOM"),
            app(3, "Doom?"),
            app(4, "Quake"),
        ];
        let folder = Folder::new();
        export(&folder.0, SERVER, &apps).unwrap();
        let names = folder.names();
        assert_eq!(names.len(), 4);
        assert!(names.contains(&format!("Doom ({}).photon", Uuid::from_u128(1))));
        assert!(names.contains(&format!("DOOM ({}).photon", Uuid::from_u128(2))));
        assert!(names.contains(&"Doom_.photon".to_owned()));
        apps.reverse();
        let other = Folder::new();
        export(&other.0, SERVER, &apps).unwrap();
        assert_eq!(other.names(), names);
    }

    /// Names equal only to the file system: each app still has its own file.
    #[test]
    fn names_the_file_system_holds_equal_do_not_overwrite_each_other() {
        let folder = Folder::new();
        let apps = [app(1, "Pok\u{e9}"), app(2, "Poke\u{301}")];
        for _ in 0..2 {
            assert_eq!(export(&folder.0, SERVER, &apps).unwrap().written, 2);
            let ids: HashSet<Uuid> = folder
                .names()
                .iter()
                .map(|name| read_launcher_file(&folder.0.join(name)).unwrap().app_id)
                .collect();
            assert_eq!(ids.len(), 2);
            assert_eq!(folder.names().len(), 2);
        }
    }

    #[test]
    fn another_programs_file_is_left_alone() {
        let folder = Folder::new();
        fs::write(folder.0.join("Doom.photon"), "my notes").unwrap();
        fs::write(folder.0.join("save.dat"), "x").unwrap();
        fs::create_dir(folder.0.join("Quake.photon")).unwrap();
        let apps = [app(1, "Doom"), app(2, "Quake"), app(3, "Myst")];
        let report = export(&folder.0, SERVER, &apps).unwrap();
        assert_eq!((report.written, report.skipped, report.failed), (1, 2, 0));
        assert_eq!(
            report.message(),
            "1 launcher file is in the folder. 2 left out: another file already has that name."
        );
        assert_eq!(folder.read("Doom.photon"), "my notes");
        assert_eq!(folder.read("save.dat"), "x");
        // One of ours for an app that left the library stays too.
        export(&folder.0, SERVER, &[app(4, "Riven")]).unwrap();
        assert!(folder.names().contains(&"Myst.photon".to_owned()));
    }

    /// Whatever the titles say, everything written is directly in the folder.
    #[test]
    fn nothing_is_written_outside_the_folder() {
        let folder = Folder::new();
        let titles = [
            "../escape",
            "..",
            "/tmp/escape",
            "a/../../escape",
            "..\\escape",
            "~/escape",
            "\0",
            "C:escape",
            "sub/dir/escape",
            "../games/../escape",
        ];
        let apps: Vec<_> = (1..).zip(titles).map(|(n, title)| app(n, title)).collect();
        let report = export(&folder.0, SERVER, &apps).unwrap();
        assert_eq!(report.written, titles.len());
        assert_eq!(folder.names().len(), titles.len());
        for entry in fs::read_dir(&folder.0).unwrap() {
            assert!(entry.unwrap().file_type().unwrap().is_file());
        }
        let beside = fs::read_dir(folder.0.parent().unwrap()).unwrap().count();
        assert_eq!(beside, 1, "only the folder itself");
    }

    #[test]
    fn a_folder_that_is_gone_is_an_error() {
        let folder = Folder::new();
        assert!(export(&folder.0.join("gone"), SERVER, &[app(1, "Doom")]).is_err());
        assert!(!folder.0.join("gone").exists());
    }
}
