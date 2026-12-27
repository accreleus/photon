//! How many files the app may have open. macOS starts an app with 256, and GLib ends the process when it
//! gets no more: a stream has about 60 open, and the app some of its own.
//!
//! Raised to [`WANTED`] and no further: `select` has room for that many (`FD_SETSIZE`), and GLib's main
//! loops wait with it on macOS. Before 2.88 GLib did not look whether a descriptor fits. With a
//! limit of 1024 there is none that does not.

const WANTED: u64 = 1024;

/// `RLIMIT_NOFILE` of `<sys/resource.h>`.
const RLIMIT_NOFILE: i32 = 8;

/// `struct rlimit`. No limit is `RLIM_INFINITY`, a number above every other.
#[repr(C)]
#[derive(Clone, Copy)]
struct Limit {
    soft: u64,
    hard: u64,
}

extern "C" {
    fn getrlimit(resource: i32, limit: *mut Limit) -> i32;
    fn setrlimit(resource: i32, limit: *const Limit) -> i32;
}

/// The soft limit to ask for, if `limit` is too low: never lower than it is, never above the hard one.
fn raised(limit: Limit) -> Option<u64> {
    let target = WANTED.min(limit.hard);
    (limit.soft < target).then_some(target)
}

fn read() -> std::io::Result<Limit> {
    let mut limit = Limit { soft: 0, hard: 0 };
    // SAFETY: `limit` is a `struct rlimit` that lives through the call.
    match unsafe { getrlimit(RLIMIT_NOFILE, &mut limit) } {
        0 => Ok(limit),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// Raise the limit of open files, and say in the log what it is then. If it cannot be raised, the app goes
/// on with what it has. Before any thread, and before GStreamer. What the app starts inherits it.
pub fn raise_limit() {
    let raise = || -> std::io::Result<Option<(u64, u64)>> {
        let limit = read()?;
        let Some(soft) = raised(limit) else {
            return Ok(None);
        };
        let wanted = Limit { soft, ..limit };
        // SAFETY: as above.
        if unsafe { setrlimit(RLIMIT_NOFILE, &wanted) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Some((limit.soft, read()?.soft)))
    };
    match raise() {
        Ok(None) => {}
        Ok(Some((from, to))) => crate::log_line!("photon: open files: up to {to}, not {from}"),
        Err(error) => crate::log_line!("photon: the limit of open files stays: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{raise_limit, raised, read, Limit, WANTED};

    #[test]
    fn the_limit_goes_up_to_what_select_holds_and_no_further() {
        const NONE: u64 = i64::MAX as u64;
        for (soft, hard, expected) in [
            // As macOS starts an app.
            (256, NONE, Some(1024)),
            (1023, NONE, Some(1024)),
            // Enough already: never lower.
            (1024, NONE, None),
            (4096, NONE, None),
            (NONE, NONE, None),
            // Never above the hard one.
            (256, 512, Some(512)),
            (512, 512, None),
            (256, 1024, Some(1024)),
        ] {
            assert_eq!(raised(Limit { soft, hard }), expected, "{soft} of {hard}");
        }
    }

    /// In a process of its own, started with 256 as macOS starts an app: the limit is the process's.
    #[test]
    fn a_process_with_256_gets_1024_and_says_so() {
        let most = WANTED.min(read().unwrap().hard);
        if most <= 256 {
            crate::log_line!(
                "SKIP a_process_with_256_gets_1024_and_says_so: no more than {most} files here"
            );
            return;
        }
        const CHILD: &str = "PHOTON_TEST_RAISES_ITS_LIMIT";
        const NAME: &str =
            "platform::macos::open_files::tests::a_process_with_256_gets_1024_and_says_so";
        if std::env::var_os(CHILD).is_some() {
            assert_eq!(read().unwrap().soft, 256);
            raise_limit();
            assert_eq!(read().unwrap().soft, most);
            return;
        }
        let output = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "ulimit -S -n 256 && exec \"$0\" --exact \"$1\" --nocapture",
            ])
            .arg(std::env::current_exe().unwrap())
            .arg(NAME)
            .env(CHILD, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{said}");
        let expected = format!("open files: up to {most}, not 256");
        assert!(said.contains(&expected), "{said}");
    }
}
