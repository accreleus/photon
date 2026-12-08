//! The Unix socket: an accept thread, and per connection a reader thread (request lines in) and a
//! writer thread (response and event lines out). Nothing here touches the model: every request
//! goes to the main thread as an [`Incoming`] on one channel, and lines come back through each
//! connection's bounded writer queue ([`Connection`]), so a client that stops reading never blocks
//! the main thread: its queue fills and it is dropped.

use quasar_client_core::sync::Mutex;
use quasar_client_core::timing::Instant;
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::net::Shutdown;
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, PoisonError};

use super::protocol::ConnId;
use crate::wake::Wake;

/// The longest request line read; a longer one closes the connection.
const MAX_LINE: usize = 1 << 20;
/// How many lines may wait for one client to read them. More than the event history, so a
/// replay fits; a client that falls this far behind is dropped.
pub const QUEUE: usize = 8192;

/// What the socket side hands the main thread.
pub enum Incoming {
    /// A client connected.
    Connected {
        conn: ConnId,
        connection: Connection,
    },
    /// One request line, and when the reader thread had it.
    Line {
        conn: ConnId,
        line: String,
        at: Instant,
    },
    /// The client closed its sending side (or the connection broke). Replies still owed go out
    /// before the connection is closed (`Pilot`).
    ReadClosed { conn: ConnId },
}

/// The main thread's end of one connection: its bounded line queue, and the stream, to cut it.
pub struct Connection {
    lines: mpsc::SyncSender<String>,
    stream: UnixStream,
}

/// Why a line could not be queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The client is [`QUEUE`] lines behind.
    Full,
    /// The writer is gone (the client went away).
    Gone,
}

impl Connection {
    /// Queue `line`; never blocks.
    pub fn send(&self, line: String) -> Result<(), Refused> {
        self.lines.try_send(line).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => Refused::Full,
            mpsc::TrySendError::Disconnected(_) => Refused::Gone,
        })
    }

    /// Cut the connection now: queued lines are dropped, and both threads end.
    pub fn cut(self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    /// Close once the queued lines are written: the writer drains its queue, then lets go of the
    /// stream (the reader has already ended).
    pub fn finish(self) {
        drop(self);
    }
}

/// The socket file, removed when the listener goes or at quit ([`SocketFile::remove`]), and
/// only if the path is still the socket this process bound (same device and inode).
pub struct SocketFile {
    path: PathBuf,
    identity: Mutex<Option<(u64, u64)>>,
}

impl SocketFile {
    /// Remove the socket file, once. A path that now names something else is left alone.
    pub fn remove(&self) {
        let Some(identity) = self
            .identity
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        else {
            return;
        };
        if let Ok(meta) = std::fs::symlink_metadata(&self.path) {
            if meta.file_type().is_socket() && (meta.dev(), meta.ino()) == identity {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

/// The bound socket. Dropping it removes the socket file (the accept thread ends with the
/// process).
pub struct Listener {
    file: Arc<SocketFile>,
}

impl Listener {
    /// What the quit path holds to remove the socket file.
    pub fn file(&self) -> Arc<SocketFile> {
        Arc::clone(&self.file)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.file.remove();
    }
}

/// Make `path` free for a new socket: nothing there; or a dead socket, which is removed. A live
/// socket (another process answers), a symlink, or any other kind of file is refused.
fn clear_stale(path: &Path) -> io::Result<()> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !meta.file_type().is_socket() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "{} exists and is not a socket (a symlink or a file is never replaced)",
                path.display()
            ),
        ));
    }
    match UnixStream::connect(path) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            format!(
                "{} is in use: another process answers on it",
                path.display()
            ),
        )),
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
            std::fs::remove_file(path)
        }
        Err(error) => Err(io::Error::new(
            error.kind(),
            format!("{} could not be checked: {error}", path.display()),
        )),
    }
}

/// The socket's directory must be private to this user: a real directory (not a symlink), owned
/// by this uid, with no group or other permission bits. Then no other user can reach the socket
/// whatever mode `bind` gives it, and nothing touches the process-wide umask (which every file the
/// app creates would race with). `mktemp -d` makes such a directory.
pub(crate) fn check_private_parent(path: &Path) -> io::Result<()> {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let refuse = |why: String| {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{}: the automation socket's directory {why}; use a private one, for example \
                 `D=$(mktemp -d); --automation \"$D/pilot.sock\"`",
                parent.display()
            ),
        ))
    };
    let meta = std::fs::symlink_metadata(parent)
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", parent.display())))?;
    if meta.file_type().is_symlink() {
        return refuse("is a symlink".into());
    }
    if !meta.is_dir() {
        return refuse("is not a directory".into());
    }
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    let uid = unsafe { libc::geteuid() };
    if meta.uid() != uid {
        return refuse(format!(
            "is owned by uid {}, not this user ({uid})",
            meta.uid()
        ));
    }
    let mode = meta.mode() & 0o777;
    if mode & 0o077 != 0 {
        return refuse(format!(
            "has mode {mode:04o}; it must give no group or other permissions (0700)"
        ));
    }
    Ok(())
}

/// What the socket's threads send to the view: each message on the channel, then a raise of the
/// view's [`Wake`], so the pump takes it as it arrives rather than at its next turn.
#[derive(Clone)]
struct Inbox {
    channel: mpsc::Sender<Incoming>,
    wake: Wake,
}

impl Inbox {
    fn send(&self, incoming: Incoming) -> Result<(), mpsc::SendError<Incoming>> {
        self.channel.send(incoming)?;
        self.wake.raise();
        Ok(())
    }
}

/// Bind `path` (replacing a dead socket there, nothing else) for this user only, and start
/// accepting. `wake` is raised after each message sent on the receiver.
pub fn listen(path: &Path, wake: Wake) -> io::Result<(Listener, mpsc::Receiver<Incoming>)> {
    check_private_parent(path)?;
    clear_stale(path)?;
    let listener = UnixListener::bind(path)?;
    // Belt and braces: the private directory already keeps every other user out.
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    let meta = std::fs::symlink_metadata(path)?;
    let file = Arc::new(SocketFile {
        path: path.to_owned(),
        identity: Mutex::new(Some((meta.dev(), meta.ino()))),
    });
    let (channel, receiver) = mpsc::channel();
    let incoming = Inbox { channel, wake };
    std::thread::Builder::new()
        .name("photon-automation-accept".into())
        .spawn(move || {
            let mut next: ConnId = 0;
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                next += 1;
                if serve(next, stream, incoming.clone()).is_err() {
                    continue;
                }
            }
        })?;
    Ok((Listener { file }, receiver))
}

fn serve(conn: ConnId, stream: UnixStream, incoming: Inbox) -> io::Result<()> {
    let mut write = stream.try_clone()?;
    let cut = stream.try_clone()?;
    let (lines_tx, lines) = mpsc::sync_channel::<String>(QUEUE);
    let connection = Connection {
        lines: lines_tx,
        stream: cut,
    };
    if incoming
        .send(Incoming::Connected { conn, connection })
        .is_err()
    {
        return Ok(());
    }
    std::thread::Builder::new()
        .name(format!("photon-automation-write-{conn}"))
        .spawn(move || {
            for line in lines {
                if write
                    .write_all(line.as_bytes())
                    .and_then(|()| write.write_all(b"\n"))
                    .and_then(|()| write.flush())
                    .is_err()
                {
                    break;
                }
            }
        })?;
    std::thread::Builder::new()
        .name(format!("photon-automation-read-{conn}"))
        .spawn(move || {
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            loop {
                line.clear();
                match (&mut reader).take(MAX_LINE as u64).read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) if !line.ends_with('\n') && line.len() >= MAX_LINE => break,
                    Ok(_) => {}
                }
                let text = line.trim();
                if text.is_empty() {
                    continue;
                }
                let sent = incoming.send(Incoming::Line {
                    conn,
                    line: text.to_owned(),
                    at: Instant::now(),
                });
                if sent.is_err() {
                    break;
                }
            }
            let _ = incoming.send(Incoming::ReadClosed { conn });
        })?;
    Ok(())
}
