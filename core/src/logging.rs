//! Diagnostic lines on stderr that cannot take the process down.
//!
//! `eprintln!` panics when stderr cannot be written (a pipe whose reader has gone, a broken
//! redirect), and a panic in a GUI app or across an FFI boundary ends the process. Every log line
//! core and the Photon shell write goes through [`line`] instead (usually as [`log_line!`]), which
//! drops a line it cannot write. The crate denies `print_stderr` / `print_stdout` so a new direct
//! `eprintln!` fails clippy.

use std::fmt;
#[cfg(not(target_family = "wasm"))]
use std::io::Write as _;

/// Write `args` and a newline to stderr. A write that fails is dropped, never a panic. In a
/// browser, where stderr goes nowhere, the line goes to the console.
pub fn line(args: fmt::Arguments<'_>) {
    #[cfg(not(target_family = "wasm"))]
    {
        let _ = writeln!(std::io::stderr(), "{args}");
    }
    #[cfg(target_family = "wasm")]
    {
        web_sys::console::log_1(&wasm_bindgen::JsValue::from_str(&args.to_string()));
    }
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
    use crate::timing::Duration;
    use std::process::{Command, Stdio};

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
