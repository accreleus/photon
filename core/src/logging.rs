//! Diagnostic lines on stderr that cannot take the process down.
//!
//! `eprintln!` panics when stderr cannot be written (a pipe whose reader has gone, a broken
//! redirect), and a panic in a GUI app or across an FFI boundary ends the process. Every log line
//! core and the Photon shell write goes through [`line`] instead (usually as [`log_line!`]), which
//! drops a line it cannot write. The crate denies `print_stderr` / `print_stdout` so a new direct
//! `eprintln!` fails clippy.

use std::fmt;
use std::io::Write as _;

/// Write `args` and a newline to stderr. A write that fails is dropped, never a panic.
pub fn line(args: fmt::Arguments<'_>) {
    let _ = writeln!(std::io::stderr(), "{args}");
}

/// `eprintln!` that cannot panic: formats like it and writes through [`line`](crate::logging::line).
#[macro_export]
macro_rules! log_line {
    () => {
        $crate::logging::line(format_args!(""))
    };
    ($($arg:tt)*) => {
        $crate::logging::line(format_args!($($arg)*))
    };
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};
    use std::time::Duration;

    /// Set in the child process [`a_line_to_a_broken_stderr_is_dropped`] starts.
    const CHILD: &str = "QUASAR_LOGGING_BROKEN_STDERR_CHILD";

    /// The child: write lines to a stderr whose reader the parent has already closed. Does nothing
    /// in an ordinary test run.
    #[test]
    fn writes_to_a_broken_stderr() {
        if std::env::var_os(CHILD).is_none() {
            return;
        }
        // The parent closes its end right after spawning; keep writing past that point.
        for n in 0..100 {
            crate::log_line!("line {n} to a stderr nobody reads");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// stderr is a pipe whose read end is gone (EPIPE, the broken redirect a GUI app can be
    /// started with): logging drops the lines and the process carries on. `eprintln!` here
    /// panics with "failed printing to stderr".
    #[test]
    fn a_line_to_a_broken_stderr_is_dropped() {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "logging::tests::writes_to_a_broken_stderr",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stderr.take());
        let status = child.wait().unwrap();
        assert!(
            status.success(),
            "the child died writing to stderr: {status}"
        );
    }
}
