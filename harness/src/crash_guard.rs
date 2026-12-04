//! A last-resort record of which session a crashing worker was holding.
//!
//! The live harness deletes its session on every path it controls: the normal one, every error,
//! panic unwind, and both interrupts. On 2026-09-03 a run found the path it does not control —
//! GStreamer's `libgstapplemedia` null-dereferenced on the first AV1 frame, the process died of
//! `SIGSEGV`, and *nothing* ran. No `Drop`, no unwind, no handler. The session was left `running`
//! on a shared rig holding an encode slot until it was deleted by hand.
//!
//! The supervisor in [`crate::supervisor`] is the real fix: a parent that outlives the crash and
//! deletes what the worker was holding. This module is the belt to that pair of braces — if the
//! worker dies of a fatal signal *before* it has told the parent which session it created, the
//! handler here writes the id out so the parent can still find it.
//!
//! ## Why it is written the way it is
//!
//! A signal handler for `SIGSEGV` runs on a corrupted process. Almost nothing is legal in it: no
//! allocation, no `println!`, no locks, no `std::fs`. Only async-signal-safe syscalls are, so the
//! handler does exactly two things — `write(2)` a pre-formatted 37-byte buffer to a file
//! descriptor opened long before the crash, and re-raise the signal so the process still dies the
//! death it was going to die and the supervisor still sees the real signal number.
//!
//! Everything expensive — opening the file, formatting the UUID — happens in [`install`] and
//! [`arm`], on a healthy process, ahead of time.

use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering};

use uuid::Uuid;

/// A UUID in hyphenated form, plus the newline that terminates the record.
const RECORD_LEN: usize = 37;

/// Signals that mean "this process is not coming back". `SIGABRT` is in the list because that is
/// what a Rust `abort()`, a double-panic, and a failed C assertion all become — and because it is
/// how the deliberate-crash test proves this path without needing a real memory bug.
const FATAL: [i32; 6] = [
    libc::SIGSEGV,
    libc::SIGBUS,
    libc::SIGILL,
    libc::SIGFPE,
    libc::SIGABRT,
    libc::SIGTRAP,
];

/// The descriptor the handler writes to. Opened in [`install`]; never closed, because the only
/// thing that would close it is process exit, which closes it anyway.
static CRASH_FD: AtomicI32 = AtomicI32::new(-1);
/// Whether [`arm`] has stored a session id. Before a session exists there is nothing to record,
/// and writing a half-populated buffer would hand the supervisor a garbage id to DELETE.
static ARMED: AtomicBool = AtomicBool::new(false);
/// The formatted record, one atomic per byte so the handler can read it without a lock.
static RECORD: [AtomicU8; RECORD_LEN] = [const { AtomicU8::new(0) }; RECORD_LEN];

/// Open the crash file and install the handler. Call once, early, before anything that can crash.
///
/// The file is created empty and stays empty unless the process dies of a fatal signal, so an
/// empty file is the ordinary outcome and the supervisor treats it as one.
pub fn install(crash_file: &Path) -> io::Result<()> {
    let mut path = crash_file.as_os_str().as_bytes().to_vec();
    path.push(0);

    // Opened with the raw syscall rather than `File`, because the handler needs a descriptor that
    // outlives every Rust value and is never buffered: a `BufWriter`'s contents at crash time are
    // exactly the bytes that do not reach the disk.
    let fd = unsafe {
        libc::open(
            path.as_ptr() as *const libc::c_char,
            libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC,
            0o600 as libc::c_uint,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    CRASH_FD.store(fd, Ordering::SeqCst);

    for signal in FATAL {
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = handler as *const () as usize;
        // SA_RESETHAND puts the default handler back before ours runs, so the `raise` at the end
        // kills the process instead of re-entering this code forever. SA_NODEFER lets that raise
        // be delivered immediately rather than waiting for the handler to return, which it will
        // not do. SA_ONSTACK matters for SIGSEGV specifically: a stack overflow crashes with no
        // usable stack left, and without an alternate one the handler would fault again.
        //
        // Note what this costs: installing SIGSEGV and SIGBUS handlers replaces the ones Rust's
        // runtime installs to turn a stack overflow into "thread ... has overflowed its stack".
        // After this, a stack overflow in the worker is reported as a plain segfault. That is an
        // acceptable trade for a process whose job is to die in C libraries — the message is
        // worse, the cleanup is better — but it is a trade, and it applies to the worker only;
        // the supervisor never calls this.
        action.sa_flags = (libc::SA_RESETHAND | libc::SA_NODEFER | libc::SA_ONSTACK) as _;
        unsafe {
            libc::sigemptyset(&mut action.sa_mask);
            if libc::sigaction(signal, &action, std::ptr::null_mut()) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

/// Record which session a crash would orphan. Called the moment the session id is known.
pub fn arm(session_id: Uuid) {
    // Disarm first. The handler can fire between any two of the stores below, and a handler that
    // read a half-rewritten record would hand the supervisor an id built from two sessions —
    // worse than no record at all, because it would be DELETE-ed.
    disarm();

    let mut buffer = [0u8; RECORD_LEN];
    let text = session_id.hyphenated().to_string();
    let bytes = text.as_bytes();
    if bytes.len() + 1 != RECORD_LEN {
        // A hyphenated UUID is always 36 bytes. If that ever stops being true, record nothing
        // rather than a truncated id the supervisor would try to DELETE.
        return;
    }
    buffer[..bytes.len()].copy_from_slice(bytes);
    buffer[bytes.len()] = b'\n';

    for (slot, byte) in RECORD.iter().zip(buffer) {
        slot.store(byte, Ordering::SeqCst);
    }
    ARMED.store(true, Ordering::SeqCst);
}

/// Stop recording, so the handler writes nothing until [`arm`] runs again.
///
/// Called when the session is gone — a later crash then orphans nothing — and by `arm` itself
/// before it rewrites the record.
pub fn disarm() {
    ARMED.store(false, Ordering::SeqCst);
}

/// Async-signal-safe. Everything it touches is a lock-free atomic or a raw syscall.
extern "C" fn handler(signal: i32) {
    let fd = CRASH_FD.load(Ordering::SeqCst);
    if fd >= 0 && ARMED.load(Ordering::SeqCst) {
        let mut buffer = [0u8; RECORD_LEN];
        for (slot, byte) in RECORD.iter().zip(buffer.iter_mut()) {
            *byte = slot.load(Ordering::SeqCst);
        }
        // One write, one record, no retry loop: a partial write of 37 bytes to a fresh regular
        // file is not a case worth writing unreachable recovery code for inside a handler.
        unsafe {
            libc::write(fd, buffer.as_ptr() as *const libc::c_void, RECORD_LEN);
        }
    }
    // Die the death we were going to die. SA_RESETHAND already restored the default disposition,
    // so this is the real crash — the supervisor sees the true signal number and the crash
    // reporter still gets its report.
    unsafe {
        libc::raise(signal);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arming_formats_a_record_the_supervisor_can_parse() {
        let session = Uuid::new_v4();
        arm(session);
        let bytes: Vec<u8> = RECORD
            .iter()
            .map(|slot| slot.load(Ordering::SeqCst))
            .collect();
        assert_eq!(bytes.len(), RECORD_LEN);
        assert_eq!(bytes[RECORD_LEN - 1], b'\n');
        let text = String::from_utf8(bytes[..RECORD_LEN - 1].to_vec()).unwrap();
        assert_eq!(Uuid::parse_str(&text).unwrap(), session);
        disarm();
        assert!(!ARMED.load(Ordering::SeqCst));
    }

    #[test]
    fn installing_creates_the_file_and_leaves_it_empty() {
        let path = std::env::temp_dir().join(format!("quasar-crash-guard-{}.txt", Uuid::new_v4()));
        install(&path).expect("the crash file must be creatable");
        assert_eq!(
            std::fs::read(&path).unwrap().len(),
            0,
            "a process that does not crash must leave no record"
        );
        let _ = std::fs::remove_file(&path);
    }
}
