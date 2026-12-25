//! A launch asked for from outside the window: the command line (`--launch`, `--launch-file`), a
//! `photon://launch/…` link, or a launcher file holding one (`docs/design/frontend-integration.md`).
//!
//! Anything can hand Photon one of these, a web page included, so parsing is strict: a request is
//! an app id and, optionally, a saved server's id, and whatever holds anything more is refused
//! whole. Nothing here acts; [`crate::model::AppModel::open_link`] does. An error never quotes
//! its input, so no message or log line repeats what a link carried.

use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;

use quasar_client_core::storage::ServerId;
use uuid::Uuid;

use crate::wake::Wake;

/// What every link starts with. `Info.plist` registers the scheme.
const PREFIX: &str = "photon://launch/";
const SERVER_QUERY: &str = "server=";
/// The hyphenated form of a UUID, the only one accepted.
const ID_LEN: usize = 36;
/// The longest link read (the longest valid one is 95 bytes).
pub const MAX_LINK: usize = 128;
/// The longest launcher file read.
pub const MAX_FILE: u64 = 256;

/// A game to launch: the app, and the saved server it is on when that was named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaunchRequest {
    pub app_id: Uuid,
    pub server: Option<ServerId>,
}

/// Why a request was refused before anything was looked up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkError {
    /// Not `photon://launch/<app-id>`, with at most a `server` id after it. The one error for a
    /// launcher file too, whatever is wrong with it: the answer to a path says nothing of what is
    /// there.
    NotALaunchLink,
    BadAppId,
    BadServerId,
    /// A flag with no value, given twice, or that needs another one.
    BadArguments,
}

impl LinkError {
    /// A clause for a message ("… is not …"), with no full stop.
    pub const fn reason(self) -> &'static str {
        match self {
            LinkError::NotALaunchLink => "this is not a Photon launch link",
            LinkError::BadAppId => "the app id is not valid",
            LinkError::BadServerId => "the server id is not valid",
            LinkError::BadArguments => {
                "use --launch <app-id> [--server <saved-server-id>], or --launch-file <path>"
            }
        }
    }
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason())
    }
}

/// `text` as an id: 36 characters, hexadecimal and hyphens in their places.
fn id(text: &str) -> Option<Uuid> {
    // `Uuid` also reads unhyphenated, braced and `urn:` forms; their lengths differ.
    (text.len() == ID_LEN)
        .then(|| Uuid::try_parse(text).ok())
        .flatten()
}

/// The request a link holds. The whole text must be the link: nothing is trimmed or decoded.
pub fn parse_link(link: &str) -> Result<LaunchRequest, LinkError> {
    if link.len() > MAX_LINK {
        return Err(LinkError::NotALaunchLink);
    }
    let rest = link.strip_prefix(PREFIX).ok_or(LinkError::NotALaunchLink)?;
    let (app, query) = match rest.split_once('?') {
        Some((app, query)) => (app, Some(query)),
        None => (rest, None),
    };
    let app_id = id(app).ok_or(LinkError::BadAppId)?;
    let server = match query {
        None => None,
        Some(query) => {
            let value = query
                .strip_prefix(SERVER_QUERY)
                .ok_or(LinkError::NotALaunchLink)?;
            Some(id(value).ok_or(LinkError::BadServerId)?)
        }
    };
    Ok(LaunchRequest { app_id, server })
}

impl LaunchRequest {
    /// The link for this request, which [`parse_link`] reads back.
    pub fn link(&self) -> String {
        match self.server {
            Some(server) => format!("{PREFIX}{}?{SERVER_QUERY}{server}", self.app_id),
            None => format!("{PREFIX}{}", self.app_id),
        }
    }
}

/// The request the launcher file at `path` holds. It is opened without following a symlink at
/// `path` and without waiting on a named pipe.
pub fn read_launcher_file(path: &Path) -> Result<LaunchRequest, LinkError> {
    crate::platform::fs::open_list(path)
        .ok()
        .and_then(request_in)
        .ok_or(LinkError::NotALaunchLink)
}

/// The request an open launcher file holds: one link, with at most a line ending after it. What
/// the file is (a regular one, and short) is asked of the open file, not of its path.
pub(crate) fn request_in(file: File) -> Option<LaunchRequest> {
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return None;
    }
    let mut text = String::new();
    // It may have grown since.
    file.take(MAX_FILE + 1).read_to_string(&mut text).ok()?;
    if text.len() as u64 > MAX_FILE {
        return None;
    }
    let line = text.strip_suffix('\n').unwrap_or(&text);
    parse_link(line.strip_suffix('\r').unwrap_or(line)).ok()
}

/// The request the command line makes, `None` when it makes none. Arguments that are not about
/// launching are left to whoever reads them.
pub fn from_args(
    args: impl IntoIterator<Item = OsString>,
) -> Result<Option<LaunchRequest>, LinkError> {
    const FLAGS: [&str; 3] = ["--launch", "--launch-file", "--server"];
    let mut values: [Option<OsString>; 3] = Default::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let Some((flag, inline)) = FLAGS.iter().enumerate().find_map(|(at, flag)| {
            if arg == OsStr::new(flag) {
                return Some((at, None));
            }
            let value = arg.to_str()?.strip_prefix(flag)?.strip_prefix('=')?;
            Some((at, Some(OsString::from(value))))
        }) else {
            continue;
        };
        let value = inline
            .or_else(|| args.next())
            .ok_or(LinkError::BadArguments)?;
        if values[flag].replace(value).is_some() {
            return Err(LinkError::BadArguments);
        }
    }
    let text_id = |value: OsString| value.to_str().and_then(id);
    match values {
        [None, None, None] => Ok(None),
        [Some(app), None, server] => {
            let app_id = text_id(app).ok_or(LinkError::BadAppId)?;
            let server = server
                .map(|server| text_id(server).ok_or(LinkError::BadServerId))
                .transpose()?;
            Ok(Some(LaunchRequest { app_id, server }))
        }
        [None, Some(file), None] => read_launcher_file(Path::new(&file)).map(Some),
        _ => Err(LinkError::BadArguments),
    }
}

/// The links the system hands the app, until the view takes them. The system's callback has no
/// view to call, and a link that starts the app arrives before there is one. One link is kept:
/// one launch goes at a time, and a program opening thousands must not fill memory.
#[derive(Default)]
pub struct Inbox {
    link: RefCell<Option<String>>,
    wake: Wake,
}

impl Inbox {
    /// Keep the first of `links`, unless one is waiting already.
    pub fn deliver(&self, links: Vec<String>) {
        let mut waiting = self.link.borrow_mut();
        if waiting.is_none() {
            *waiting = links.into_iter().next();
            self.wake.raise();
        }
    }

    pub fn take(&self) -> Option<String> {
        self.link.borrow_mut().take()
    }

    /// What the app starts for: `asked` on the command line, else the link that started it. A
    /// link that is no request stays, to be refused once there is a window to say so in.
    pub fn startup(&self, asked: Option<LaunchRequest>) -> Option<LaunchRequest> {
        asked.or_else(|| {
            let mut waiting = self.link.borrow_mut();
            let request = parse_link(waiting.as_deref()?).ok()?;
            *waiting = None;
            Some(request)
        })
    }

    /// Resolves once a link may be waiting.
    pub fn arrived(&self) -> crate::wake::Raised {
        self.wake.raised()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = "0b9f2c1e-5a7d-4c3b-9e8f-1a2b3c4d5e6f";
    const SERVER: &str = "7c6d5e4f-3a2b-4190-8f7e-6d5c4b3a2f1e";

    fn uuid(text: &str) -> Uuid {
        Uuid::try_parse(text).unwrap()
    }

    #[test]
    fn a_link_reads_back_as_the_request_it_was_made_from() {
        for server in [None, Some(uuid(SERVER))] {
            let request = LaunchRequest {
                app_id: uuid(APP),
                server,
            };
            assert_eq!(parse_link(&request.link()), Ok(request));
            assert!(request.link().len() <= MAX_LINK);
        }
        assert_eq!(
            parse_link(&format!("photon://launch/{}", APP.to_uppercase()))
                .unwrap()
                .app_id,
            uuid(APP)
        );
    }

    #[test]
    fn anything_but_ids_refuses_the_whole_link() {
        use LinkError::{BadAppId, BadServerId, NotALaunchLink};
        let simple = APP.replace('-', "");
        let cases: Vec<(String, LinkError)> = vec![
            // Not a launch link at all.
            (String::new(), NotALaunchLink),
            ("photon:".into(), NotALaunchLink),
            ("photon://".into(), NotALaunchLink),
            ("photon://launch".into(), NotALaunchLink),
            (APP.into(), NotALaunchLink),
            (format!("photon:launch/{APP}"), NotALaunchLink),
            (format!("photon:///launch/{APP}"), NotALaunchLink),
            (format!("https://launch/{APP}"), NotALaunchLink),
            (format!("file:///launch/{APP}"), NotALaunchLink),
            (format!(" photon://launch/{APP}"), NotALaunchLink),
            // No other verb, host, port or user.
            (format!("photon://signout/{APP}"), NotALaunchLink),
            (format!("photon://launch.example/{APP}"), NotALaunchLink),
            (format!("photon://launch:8443/{APP}"), NotALaunchLink),
            (format!("photon://user:pw@launch/{APP}"), NotALaunchLink),
            // The id: empty, short, long, other forms, other characters.
            ("photon://launch/".into(), BadAppId),
            (format!("photon://launch/{simple}"), BadAppId),
            (format!("photon://launch/{{{APP}}}"), BadAppId),
            (format!("photon://launch/urn:uuid:{APP}"), BadAppId),
            (format!("photon://launch/{}", &APP[1..]), BadAppId),
            (format!("photon://launch/{APP}0"), BadAppId),
            (format!("photon://launch/g{}", &APP[1..]), BadAppId),
            (format!("photon://launch/{}", "é".repeat(18)), BadAppId),
            (format!("photon://launch/{}", "０".repeat(12)), BadAppId),
            (format!("photon://launch/{}", "-".repeat(36)), BadAppId),
            // Traversal, extra segments, encoding, control characters, fragments.
            (format!("photon://launch/../{APP}"), BadAppId),
            (format!("photon://launch/{APP}/"), BadAppId),
            (format!("photon://launch/{APP}/settings"), BadAppId),
            (format!("photon://launch//{APP}"), BadAppId),
            (format!("photon://launch/%30{}", &APP[1..]), BadAppId),
            (format!("photon://launch/{APP}%00"), BadAppId),
            (format!("photon://launch/{APP}\0"), BadAppId),
            (format!("photon://launch/{APP}\n"), BadAppId),
            (format!("photon://launch/{APP}#x"), BadAppId),
            // Queries: only one `server`, only an id.
            (format!("photon://launch/{APP}?"), NotALaunchLink),
            (format!("photon://launch/{APP}?token=x"), NotALaunchLink),
            (
                format!("photon://launch/{APP}?Server={SERVER}"),
                NotALaunchLink,
            ),
            (format!("photon://launch/{APP}?server="), BadServerId),
            (
                format!("photon://launch/{APP}?server=https://a.example"),
                BadServerId,
            ),
            (
                format!("photon://launch/{APP}?server={SERVER}&token=x"),
                BadServerId,
            ),
            (
                format!("photon://launch/{APP}?server={SERVER}#x"),
                BadServerId,
            ),
            (
                format!("photon://launch/{}", "a".repeat(5_000)),
                NotALaunchLink,
            ),
        ];
        for (link, error) in cases {
            assert_eq!(parse_link(&link), Err(error), "{link:?}");
        }
    }

    /// Every one-character change to a valid link is refused, or is another valid link: nothing
    /// panics, whatever the byte boundaries.
    #[test]
    fn a_damaged_link_is_refused_or_still_only_ids() {
        let link = LaunchRequest {
            app_id: uuid(APP),
            server: Some(uuid(SERVER)),
        }
        .link();
        for at in 0..link.len() {
            for put in ["", "/", "%", "..", "é", "\0", "a", "?", "&", "\u{202e}"] {
                let damaged = format!("{}{put}{}", &link[..at], &link[at + 1..]);
                if let Ok(request) = parse_link(&damaged) {
                    assert_eq!(request.link(), damaged.to_lowercase(), "{damaged:?}");
                }
            }
        }
    }

    fn args(list: &[&str]) -> Result<Option<LaunchRequest>, LinkError> {
        from_args(list.iter().map(OsString::from))
    }

    #[test]
    fn the_command_line_asks_for_one_launch() {
        let request = |server| {
            Ok(Some(LaunchRequest {
                app_id: uuid(APP),
                server,
            }))
        };
        assert_eq!(args(&[]), Ok(None));
        assert_eq!(args(&["--automation", "/x/y", "-psn_0_1"]), Ok(None));
        assert_eq!(args(&["--launch", APP]), request(None));
        assert_eq!(args(&[&format!("--launch={APP}")]), request(None));
        assert_eq!(
            args(&["--server", SERVER, "--launch", APP]),
            request(Some(uuid(SERVER)))
        );

        use LinkError::{BadAppId, BadArguments, BadServerId};
        for (list, error) in [
            (vec!["--launch"], BadArguments),
            (vec!["--launch", APP, "--launch", APP], BadArguments),
            (vec!["--launch", APP, "--launch-file", "x"], BadArguments),
            (vec!["--server", SERVER], BadArguments),
            (vec!["--launch-file", "x", "--server", SERVER], BadArguments),
            (vec!["--launch", ""], BadAppId),
            (vec!["--launch", "--server"], BadAppId),
            (vec!["--launch", "photon://launch/x"], BadAppId),
            (
                vec!["--launch", APP, "--server", "a.example:8443"],
                BadServerId,
            ),
            (
                vec!["--launch-file", "/nonexistent/x.photon"],
                LinkError::NotALaunchLink,
            ),
        ] {
            assert_eq!(args(&list), Err(error), "{list:?}");
        }
    }

    #[test]
    fn a_launcher_file_is_one_link_and_nothing_else() {
        let dir = std::env::temp_dir().join(format!("photon-link-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("Rally Forever.photon");
        let link = format!("photon://launch/{APP}");
        let read = |bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
            read_launcher_file(&path)
        };
        for ending in ["", "\n", "\r\n"] {
            let request = read(format!("{link}{ending}").as_bytes()).unwrap();
            assert_eq!(request.app_id, uuid(APP));
        }
        assert_eq!(
            args(&["--launch-file", path.to_str().unwrap()])
                .unwrap()
                .unwrap()
                .app_id,
            uuid(APP)
        );
        // One answer, whatever is wrong with it.
        let mut long = link.clone().into_bytes();
        long.resize(usize::try_from(MAX_FILE).unwrap() + 1, b'\n');
        for bytes in [
            format!("{link}\n{link}\n").as_bytes(),
            b"",
            b"photon://launch/not-an-id",
            &[0xff; 40],
            &[b'a'; 4_096],
            &long,
        ] {
            assert_eq!(read(bytes), Err(LinkError::NotALaunchLink));
        }
        assert_eq!(read_launcher_file(&dir), Err(LinkError::NotALaunchLink));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_inbox_keeps_the_first_link_until_it_is_taken() {
        let inbox = Inbox::default();
        assert_eq!(inbox.take(), None);
        inbox.deliver(vec!["a".into(), "b".into()]);
        inbox.deliver(vec!["c".into()]);
        assert_eq!(inbox.take().as_deref(), Some("a"));
        assert_eq!(inbox.take(), None);
        inbox.deliver(vec!["d".into()]);
        assert_eq!(inbox.take().as_deref(), Some("d"));
    }

    #[test]
    fn the_app_starts_for_the_command_line_else_the_link_that_started_it() {
        let request = |id| LaunchRequest {
            app_id: uuid(id),
            server: None,
        };
        let inbox = Inbox::default();
        assert_eq!(inbox.startup(None), None);
        inbox.deliver(vec![request(APP).link()]);
        assert_eq!(inbox.startup(Some(request(SERVER))), Some(request(SERVER)));
        assert_eq!(inbox.startup(None), Some(request(APP)));
        assert_eq!(inbox.take(), None, "once");
        inbox.deliver(vec!["photon://other".into()]);
        assert_eq!(inbox.startup(None), None);
        assert!(inbox.take().is_some(), "left to be refused");
    }

    /// The scheme parsed here is the one the bundle registers.
    #[test]
    fn the_bundle_registers_the_scheme() {
        let plist = include_str!("../macos/Info.plist");
        let (_, urls) = plist
            .split_once("<key>CFBundleURLSchemes</key>")
            .expect("CFBundleURLSchemes in Info.plist");
        let (schemes, _) = urls.split_once("</array>").unwrap();
        let scheme = PREFIX.split_once("://").unwrap().0;
        assert!(schemes.contains(&format!("<string>{scheme}</string>")));
        assert_eq!(schemes.matches("<string>").count(), 1);
    }
}
