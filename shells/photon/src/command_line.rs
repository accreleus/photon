//! The `photon` binary's command line, read once: every flag of every build, the debug-only ones
//! too, so none is scanned for a second time and what one build ignores another reads the same
//! way. Reading it does nothing; the binary (`main.rs`) acts on what it asks for. `--version` alone
//! is answered there, before this.
//!
//! An argument this app does not know is left alone (the system adds its own). One that is not
//! text is an error, and no error repeats an argument.

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

use crate::launch_link::{id, read_launcher_file, LaunchRequest, LinkError};

/// What the command line asks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandLine {
    /// `--probe-media-runtime`: report the media runtime and exit.
    pub probe_media_runtime: bool,
    /// `--forget-dev-keychain`: clear a debug build's Keychain items and exit.
    pub forget_dev_keychain: bool,
    /// `--automation <socket>`: serve the automation driver there.
    pub automation: Option<PathBuf>,
    pub launch: Option<Launch>,
}

/// A game to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// `--launch <app-id> [--server <saved-server-id>]`.
    App(LaunchRequest),
    /// `--launch-file <path>`: the launcher file that names it, not read yet.
    File(PathBuf),
}

impl Launch {
    /// The request, read from the launcher file when that was given.
    pub fn request(self) -> Result<LaunchRequest, LinkError> {
        match self {
            Launch::App(request) => Ok(request),
            Launch::File(path) => read_launcher_file(&path),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgError {
    /// An argument that is not text.
    NotUnderstood,
    /// A flag with no value, given twice, or that needs or excludes another one.
    Usage,
    /// `--launch` or `--server` with something other than an id.
    BadId(LinkError),
}

impl fmt::Display for ArgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ArgError::NotUnderstood => f.write_str("an argument was not understood"),
            ArgError::Usage => f.write_str(
                "use --launch <app-id> [--server <saved-server-id>], or --launch-file <path>; \
                 each flag goes once, with its value",
            ),
            ArgError::BadId(error) => error.fmt(f),
        }
    }
}

impl CommandLine {
    /// Read `args`, the program's name left out.
    pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self, ArgError> {
        const VALUED: [&str; 4] = ["--launch", "--launch-file", "--server", "--automation"];
        let mut line = CommandLine::default();
        let mut values: [Option<String>; 4] = Default::default();
        let mut args = args
            .into_iter()
            .map(|arg| arg.into_string().map_err(|_| ArgError::NotUnderstood));
        while let Some(arg) = args.next().transpose()? {
            let (flag, inline) = match arg.split_once('=') {
                Some((flag, value)) => (flag, Some(value)),
                None => (arg.as_str(), None),
            };
            match (VALUED.iter().position(|known| *known == flag), inline) {
                (Some(at), _) => {
                    let value = match inline {
                        Some(value) => value.to_owned(),
                        None => args.next().ok_or(ArgError::Usage)??,
                    };
                    if values[at].replace(value).is_some() {
                        return Err(ArgError::Usage);
                    }
                }
                (None, None) if flag == "--probe-media-runtime" => line.probe_media_runtime = true,
                (None, None) if flag == "--forget-dev-keychain" => line.forget_dev_keychain = true,
                (None, _) => {}
            }
        }
        let [app, file, server, automation] = values;
        line.automation = automation.map(PathBuf::from);
        line.launch = match (app, file, server) {
            (None, None, None) => None,
            (Some(app), None, server) => Some(Launch::App(LaunchRequest {
                app_id: id(&app).ok_or(ArgError::BadId(LinkError::BadAppId))?,
                server: server
                    .map(|server| id(&server).ok_or(ArgError::BadId(LinkError::BadServerId)))
                    .transpose()?,
            })),
            (None, Some(file), None) => Some(Launch::File(PathBuf::from(file))),
            _ => return Err(ArgError::Usage),
        };
        Ok(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    const APP: &str = "0b9f2c1e-5a7d-4c3b-9e8f-1a2b3c4d5e6f";
    const SERVER: &str = "7c6d5e4f-3a2b-4190-8f7e-6d5c4b3a2f1e";

    fn uuid(text: &str) -> Uuid {
        Uuid::try_parse(text).unwrap()
    }

    fn parse(list: &[&str]) -> Result<CommandLine, ArgError> {
        CommandLine::parse(list.iter().map(OsString::from))
    }

    #[test]
    fn it_asks_for_one_launch() {
        let asks = |server| {
            Ok(CommandLine {
                launch: Some(Launch::App(LaunchRequest {
                    app_id: uuid(APP),
                    server,
                })),
                ..CommandLine::default()
            })
        };
        assert_eq!(parse(&["--launch", APP]), asks(None));
        assert_eq!(parse(&[&format!("--launch={APP}")]), asks(None));
        assert_eq!(
            parse(&["--server", SERVER, "--launch", APP]),
            asks(Some(uuid(SERVER)))
        );
        assert_eq!(
            parse(&["--launch-file", "/x/Doom.photon"]).unwrap().launch,
            Some(Launch::File("/x/Doom.photon".into()))
        );
        use LinkError::{BadAppId, BadServerId};
        for (list, error) in [
            (vec!["--launch"], ArgError::Usage),
            (vec!["--launch", APP, "--launch", APP], ArgError::Usage),
            (vec!["--launch", APP, "--launch-file", "x"], ArgError::Usage),
            (vec!["--server", SERVER], ArgError::Usage),
            (
                vec!["--launch-file", "x", "--server", SERVER],
                ArgError::Usage,
            ),
            (vec!["--launch", ""], ArgError::BadId(BadAppId)),
            (vec!["--launch", "--server"], ArgError::BadId(BadAppId)),
            (
                vec!["--launch", "photon://launch/x"],
                ArgError::BadId(BadAppId),
            ),
            (
                vec!["--launch", APP, "--server", "a.example:8443"],
                ArgError::BadId(BadServerId),
            ),
        ] {
            assert_eq!(parse(&list), Err(error), "{list:?}");
        }
    }

    #[test]
    fn every_flag_is_read_in_one_pass() {
        assert_eq!(parse(&[]), Ok(CommandLine::default()));
        assert_eq!(
            parse(&["-psn_0_1", "-AppleLanguages", "(de)", "é", "--other=x"]),
            Ok(CommandLine::default()),
            "what is not ours is left alone"
        );
        let line = parse(&[
            "--probe-media-runtime",
            "--automation",
            "/tmp/x.sock",
            "--forget-dev-keychain",
        ])
        .unwrap();
        assert!(line.probe_media_runtime && line.forget_dev_keychain);
        assert_eq!(line.automation, Some("/tmp/x.sock".into()));
        assert_eq!(
            parse(&["--automation=/tmp/y=z.sock"]).unwrap().automation,
            Some("/tmp/y=z.sock".into())
        );
        assert_eq!(parse(&["--automation"]), Err(ArgError::Usage));
        // A flag's value is never a flag of its own.
        let line = parse(&["--automation", "--probe-media-runtime"]).unwrap();
        assert!(!line.probe_media_runtime);
    }

    /// Wherever it stands, with any flag: an ordinary error that does not repeat it.
    #[cfg(unix)]
    #[test]
    fn an_argument_that_is_not_text_is_an_ordinary_error() {
        // SAFETY: made on the platform it is read on, from bytes that are not UTF-8.
        let odd = |bytes: &[u8]| unsafe { OsString::from_encoded_bytes_unchecked(bytes.to_vec()) };
        for args in [
            vec![odd(b"\xffsecret")],
            vec!["--automation".into(), odd(b"/tmp/secret\xff")],
            vec!["--launch".into(), odd(b"secret\xff")],
            vec![odd(b"--launch=secret\xff")],
            vec!["--probe-media-runtime".into(), odd(b"\xfe\xff")],
        ] {
            let error = CommandLine::parse(args).unwrap_err();
            assert_eq!(error, ArgError::NotUnderstood);
            assert_eq!(error.to_string(), "an argument was not understood");
        }
    }
}
