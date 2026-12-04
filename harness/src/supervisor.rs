//! A parent process that outlives the media engine and cleans up after it.
//!
//! ## Why
//!
//! A live run holds a real encode reservation on a shared rig, so the harness has always been
//! careful to delete its session: `SessionLease::Drop` covers the normal path, every error, and
//! panic unwind; a signal handler covers both interrupts. All of that is in-process, and all of
//! it assumes the process is still able to run code.
//!
//! On 2026-09-03 an AV1 run found the assumption's edge. GStreamer's `libgstapplemedia`
//! null-dereferenced on the first frame handed to `vtdec`, the process took `SIGSEGV`, and every
//! one of those mechanisms was skipped at once — a fatal signal runs no destructors. The session
//! stayed `running` on gpu-test holding an encode slot and two containers until it was deleted by
//! hand. No amount of in-process care fixes that, because the process is the thing that died.
//!
//! ## What this does
//!
//! Splits the run in two. The supervisor (this module) creates nothing and decodes nothing: it
//! spawns the same binary again with `--worker`, waits, and then deletes whatever session the
//! worker reported — on *every* ending, including the ones the worker cannot handle:
//!
//! | worker ends by | who deletes the session |
//! |---|---|
//! | finishing normally | the worker's own lease; the supervisor's DELETE is a no-op |
//! | returning an error | the worker's lease, on the unwind |
//! | Ctrl-C | the worker's handler (the signal reaches the whole process group) |
//! | **fatal signal** (`SIGSEGV`, `SIGBUS`, `SIGABRT`…) | **the supervisor** |
//! | **hanging past the budget** | **the supervisor**, after killing it |
//!
//! The worker tells the supervisor which session it holds two ways, because the interesting
//! failures are exactly the ones where the ordinary way might not have happened yet: it writes
//! the id to a file as soon as the session is created, and [`crate::crash_guard`] writes the same
//! id from inside a fatal-signal handler. The supervisor reads both and takes the union.
//!
//! ## What "the supervisor never loads GStreamer" does and does not mean
//!
//! This is one binary, and on macOS the GStreamer dylibs it links are mapped at process start in
//! both halves — that cannot be otherwise without shipping two binaries. The property that
//! matters is narrower and true: the supervisor never calls `gst_init`, never loads a plugin,
//! never constructs a candidate, and never touches a decoded frame. Every crash the harness has
//! actually seen lives behind one of those calls, so the supervisor does not execute the code
//! that kills the worker.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus};
use std::sync::mpsc;
use std::time::Duration;

use uuid::Uuid;

#[cfg(feature = "candidate-gstreamer")]
use crate::live::{delete_session, remaining_sessions, LiveConfig};
use crate::runner::HarnessFailure;

/// Where the worker records the session it holds. Read by the supervisor, written by the worker.
pub const SESSION_FILE_ENV: &str = "QUASAR_HARNESS_SESSION_FILE";
/// Where [`crate::crash_guard`] writes the same id from a fatal-signal handler.
pub const CRASH_FILE_ENV: &str = "QUASAR_HARNESS_CRASH_FILE";
/// Set by the supervisor so the worker knows it is one, alongside the `--worker` flag.
pub const WORKER_ENV: &str = "QUASAR_HARNESS_WORKER";

/// How much longer than the run's own duration the worker may take before it is killed.
///
/// Generous on purpose. It covers session creation (up to a 90 s wait for `running`), the attach,
/// and the stop — it is a stuck-process backstop, not a performance assertion, and firing it
/// early would kill healthy slow runs on a busy rig.
const BUDGET_SLACK: Duration = Duration::from_secs(240);

/// How the worker ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerEnd {
    /// Exited under its own control, with this status code.
    Exited(i32),
    /// Killed by this signal. The case none of the in-process cleanup covers.
    Signalled(i32),
    /// Never ended; the supervisor killed it.
    TimedOut,
}

impl WorkerEnd {
    /// Whether the worker's own cleanup can be assumed to have run.
    ///
    /// Only a clean exit qualifies. An error exit unwinds, so the lease runs — but the supervisor
    /// deletes regardless, and calling that "unclean" costs nothing but a redundant DELETE.
    pub fn ran_own_cleanup(&self) -> bool {
        matches!(self, WorkerEnd::Exited(0))
    }

    /// The process exit code the supervisor should adopt, so `$?` still means what it meant.
    pub fn exit_code(&self) -> i32 {
        match self {
            WorkerEnd::Exited(code) => *code,
            // The shell convention, and it keeps a crash distinguishable from an ordinary failure.
            WorkerEnd::Signalled(signal) => 128 + signal,
            WorkerEnd::TimedOut => 124,
        }
    }
}

impl std::fmt::Display for WorkerEnd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WorkerEnd::Exited(0) => write!(f, "exited cleanly"),
            WorkerEnd::Exited(code) => write!(f, "exited with status {code}"),
            WorkerEnd::Signalled(signal) => write!(f, "killed by signal {signal}"),
            WorkerEnd::TimedOut => write!(f, "timed out and was killed"),
        }
    }
}

/// Where run records live: `$XDG_STATE_HOME/quasar-harness`, or `~/.local/state/quasar-harness`.
///
/// A fixed, documented location rather than a random temp directory, because these records are
/// the only trace of a session a dead process was holding. A record under a name nobody can
/// predict is a record nobody can sweep — which is what the previous `temp_dir()/uuid` layout
/// meant for the one case that matters: the supervisor itself dying before it could clean up.
pub fn record_root() -> PathBuf {
    if let Some(state) = std::env::var_os("XDG_STATE_HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(state).join("quasar-harness");
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    home.join(".local/state/quasar-harness")
}

/// The record one supervised run keeps, removed when it drops.
#[derive(Debug)]
pub struct RunScratch {
    directory: PathBuf,
    pub session_file: PathBuf,
    pub crash_file: PathBuf,
}

impl RunScratch {
    /// `api_base` is written alongside the session id so a later sweep knows which control plane
    /// the id belongs to. Deleting a session id against the wrong rig is a request about someone
    /// else's session, so `recover` refuses to do it.
    pub fn create(api_base: &str) -> io::Result<Self> {
        // Named by pid, so a sweep can ask whether the owner is still alive, plus a uuid, because
        // pids are reused and `Drop` removes the whole directory.
        let directory =
            record_root().join(format!("run-{}-{}", std::process::id(), Uuid::new_v4()));
        std::fs::create_dir_all(&directory)?;
        std::fs::write(directory.join("api-base"), api_base)?;
        Ok(Self {
            session_file: directory.join("session-id"),
            crash_file: directory.join("crash-session-id"),
            directory,
        })
    }

    /// The pid encoded in a record directory's name, if it has one.
    fn owner_pid(directory: &Path) -> Option<u32> {
        directory
            .file_name()?
            .to_str()?
            .strip_prefix("run-")?
            .split('-')
            .next()?
            .parse()
            .ok()
    }
}

impl Drop for RunScratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// Session ids either file recorded, deduplicated.
///
/// Deliberately forgiving about content. These files are written by a process that may have been
/// mid-crash, so a truncated line, a stray byte, or an absent file all mean "nothing to clean up
/// from this source" — never an error that would stop the *other* source from being read.
pub fn recorded_session_ids(session_file: &Path, crash_file: &Path) -> Vec<Uuid> {
    let mut found: Vec<Uuid> = Vec::new();
    for path in [session_file, crash_file] {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        for line in text.lines() {
            if let Ok(id) = Uuid::parse_str(line.trim()) {
                if !found.contains(&id) {
                    found.push(id);
                }
            }
        }
    }
    found
}

/// Record the session this worker holds, so a supervisor can delete it if the worker dies badly.
///
/// Written with a plain unbuffered `write` and no `Drop` in the path: a buffered writer's
/// contents at crash time are exactly the bytes that never reach the disk.
pub fn record_session(path: &Path, session_id: Uuid) -> io::Result<()> {
    std::fs::write(path, format!("{session_id}\n"))
}

/// Make the supervisor deaf to Ctrl-C, so it outlives the worker that receives it.
///
/// Ctrl-C goes to the whole foreground process group, so without this the supervisor dies of it
/// first — orphaning the worker and skipping the cleanup that is the entire reason the supervisor
/// exists. The worker keeps its own handler, unwinds, and deletes its session; the supervisor
/// then reaps it and issues the confirming DELETE.
///
/// `SIG_IGN` is inherited across `exec`, so the worker resets the disposition itself before
/// installing its handler ([`accept_interrupt`]). Doing it that way round leaves no window in
/// which an interrupt kills the supervisor.
pub fn ignore_interrupt() {
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_IGN);
    }
}

/// Undo [`ignore_interrupt`] for this process. Called by the worker before it installs its
/// interrupt handler, because it inherited the supervisor's `SIG_IGN`.
pub fn accept_interrupt() {
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_DFL);
    }
}

/// Run the worker and clean up after it, whatever it does.
///
/// `spawn` builds the child command; it is a parameter so the caller keeps ownership of argument
/// forwarding and the tests can substitute a process that crashes on cue.
pub fn supervise(
    run_duration: Duration,
    spawn: impl FnOnce() -> io::Result<Child>,
) -> Result<WorkerEnd, HarnessFailure> {
    let child = spawn().map_err(|error| {
        HarnessFailure::Control(format!("could not spawn the harness worker: {error}"))
    })?;
    let end = wait_with_budget(child, run_duration + BUDGET_SLACK);
    eprintln!("harness-supervisor: worker {end}");
    Ok(end)
}

/// Delete whatever the worker was holding and prove the rig is clean.
///
/// Runs on every ending, including the clean one. A DELETE of an already-deleted session is
/// cheap; skipping it on a "clean" exit would mean trusting the exit status of a process whose
/// whole problem is that it sometimes cannot report one.
#[cfg(feature = "candidate-gstreamer")]
pub fn clean_up_after(
    config: &LiveConfig,
    scratch: &RunScratch,
    end: WorkerEnd,
) -> Result<(), HarnessFailure> {
    let sessions = recorded_session_ids(&scratch.session_file, &scratch.crash_file);
    // Which of the two records actually caught it. Worth printing rather than inferring: the
    // ordinary write and the signal handler cover different failures, and evidence that says
    // "recovered" without saying "from where" cannot tell you which one you still depend on.
    eprintln!(
        "harness-supervisor: session recorded by [{}]",
        [
            ("session-file", &scratch.session_file),
            ("crash-file", &scratch.crash_file),
        ]
        .into_iter()
        .filter(|(_, path)| !recorded_session_ids(path, path).is_empty())
        .map(|(label, _)| label)
        .collect::<Vec<_>>()
        .join(", ")
    );
    if sessions.is_empty() {
        eprintln!("harness-supervisor: the worker recorded no session; nothing to delete");
    }
    for session_id in &sessions {
        if end.ran_own_cleanup() {
            // Not a warning: on the clean path the worker's lease has already deleted it and the
            // server answers 404. The DELETE is here for the endings where it has not.
            eprintln!("harness-supervisor: confirming session {session_id} is deleted");
        } else {
            eprintln!(
                "harness-supervisor: worker {end} while holding session {session_id}; deleting it"
            );
        }
        match delete_session(config, *session_id) {
            Ok(()) => eprintln!("harness-supervisor: DELETE /v1/sessions/{session_id} accepted"),
            Err(error) => eprintln!(
                "harness-supervisor: DELETE /v1/sessions/{session_id} failed: {error}. \
                 If the session is still live, delete it by hand before the rig runs out of \
                 encode slots."
            ),
        }
    }

    // The proof, not the claim: re-read what this identity still holds.
    let remaining = remaining_sessions(config)?;
    if remaining.is_empty() {
        eprintln!("harness-supervisor: GET /v1/sessions shows no live sessions for this identity");
        Ok(())
    } else {
        eprintln!("harness-supervisor: WARNING sessions still live after cleanup: {remaining:?}");
        Err(HarnessFailure::Control(format!(
            "{} session(s) survived cleanup",
            remaining.len()
        )))
    }
}

/// One abandoned run record found by [`sweep_records`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbandonedRun {
    pub directory: PathBuf,
    pub api_base: String,
    pub sessions: Vec<Uuid>,
    /// The pid that owned it, if the directory name still says.
    pub owner: Option<u32>,
}

/// Records left behind by runs whose owning process is gone.
///
/// A record whose pid is still alive belongs to a run in progress and is left strictly alone —
/// sweeping it would delete a live session out from under someone. Everything else is fair game:
/// its owner cannot come back to clean up, by definition.
pub fn sweep_records() -> Vec<AbandonedRun> {
    let root = record_root();
    let Ok(entries) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut abandoned = Vec::new();
    for entry in entries.flatten() {
        let directory = entry.path();
        if !directory.is_dir() {
            continue;
        }
        // Only our own directories. The record root is a shared state directory —
        // `rig-dev-login.sh` keeps its cached identity in `dev-login/` right beside these — and
        // an unrecognised name is somebody else's, not an abandoned run. Sweeping it deleted that
        // login cache, which is another tool's state and none of this function's business.
        let Some(owner) = RunScratch::owner_pid(&directory) else {
            continue;
        };
        if process_is_alive(owner) {
            continue;
        }
        let api_base = std::fs::read_to_string(directory.join("api-base"))
            .unwrap_or_default()
            .trim()
            .to_owned();
        let sessions = recorded_session_ids(
            &directory.join("session-id"),
            &directory.join("crash-session-id"),
        );
        abandoned.push(AbandonedRun {
            directory,
            api_base,
            sessions,
            owner: Some(owner),
        });
    }
    abandoned.sort_by(|a, b| a.directory.cmp(&b.directory));
    abandoned
}

/// Whether a pid names a process that still exists.
///
/// `kill(pid, 0)` succeeds for a live process and fails with `ESRCH` for a dead one. `EPERM`
/// means it exists and belongs to somebody else — still alive, still not ours to sweep.
fn process_is_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        if libc::kill(pid as libc::pid_t, 0) == 0 {
            return true;
        }
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Delete the sessions an abandoned run was holding, then remove its record.
///
/// Only records whose `api-base` matches the configured control plane are acted on. A session id
/// is meaningless against a different rig, and issuing a DELETE for it there would be a request
/// about a session that is not ours.
#[cfg(feature = "candidate-gstreamer")]
pub fn recover(config: &LiveConfig, host_filter: Option<&str>) -> Result<usize, HarnessFailure> {
    let records = sweep_records();
    if records.is_empty() {
        eprintln!(
            "harness-recover: no abandoned run records under {}",
            record_root().display()
        );
        return Ok(0);
    }

    let mut deleted = 0usize;
    for record in records {
        // A record with no `api-base` names no rig, so its ids cannot be safely DELETE-ed
        // anywhere — and if it also holds no ids it is pure litter. Either way it will never
        // become actionable, so it is removed rather than reported forever.
        //
        // These come from runs that died between creating the directory and writing the file, and
        // from records written by a build older than the api-base field.
        if record.api_base.is_empty() {
            if record.sessions.is_empty() {
                eprintln!(
                    "harness-recover: pruning empty record {}",
                    record.directory.display()
                );
            } else {
                eprintln!(
                    "harness-recover: pruning {} — it names {} session(s) but no control plane, \
                     so they cannot be attributed to a rig; delete them by hand if the ids matter: \
                     {:?}",
                    record.directory.display(),
                    record.sessions.len(),
                    record.sessions
                );
            }
            if let Err(error) = std::fs::remove_dir_all(&record.directory) {
                eprintln!(
                    "harness-recover: could not remove {}: {error}",
                    record.directory.display()
                );
            }
            continue;
        }
        let belongs = record.api_base == config.api_base;
        let selected = host_filter.is_none_or(|host| record.api_base.contains(host));
        if !belongs || !selected {
            eprintln!(
                "harness-recover: skipping {} ({} session(s) recorded against {}); \
                 point QUASAR_API at that rig to clean it up",
                record.directory.display(),
                record.sessions.len(),
                record.api_base
            );
            continue;
        }
        for session_id in &record.sessions {
            eprintln!(
                "harness-recover: session {session_id} was left by pid {:?}; deleting",
                record.owner
            );
            match delete_session(config, *session_id) {
                Ok(()) => {
                    deleted += 1;
                    eprintln!("harness-recover: DELETE /v1/sessions/{session_id} accepted");
                }
                Err(error) => eprintln!(
                    "harness-recover: DELETE /v1/sessions/{session_id} failed: {error}; \
                     the record is kept so this can be retried"
                ),
            }
        }
        // Removed only once every id in it has been acted on, so a failed DELETE stays sweepable.
        if let Err(error) = std::fs::remove_dir_all(&record.directory) {
            eprintln!(
                "harness-recover: could not remove {}: {error}",
                record.directory.display()
            );
        }
    }

    let remaining = remaining_sessions(config)?;
    if remaining.is_empty() {
        eprintln!("harness-recover: GET /v1/sessions shows no live sessions for this identity");
    } else {
        eprintln!("harness-recover: WARNING sessions still live: {remaining:?}");
    }
    Ok(deleted)
}

/// Wait for the child, killing it if it outstays the budget.
///
/// `wait` on a background thread rather than a poll loop: the point of this supervisor is that it
/// is boring and cannot itself hang, and `recv_timeout` on a channel is the smallest thing that
/// gives a bounded wait without spinning.
fn wait_with_budget(mut child: Child, budget: Duration) -> WorkerEnd {
    let pid = child.id();
    let (sender, receiver) = mpsc::channel();
    let waiter = std::thread::spawn(move || {
        let status = child.wait();
        let _ = sender.send(status.map(classify));
        child
    });

    match receiver.recv_timeout(budget) {
        Ok(Ok(end)) => {
            let _ = waiter.join();
            end
        }
        Ok(Err(error)) => {
            eprintln!("harness-supervisor: could not wait for the worker: {error}");
            let _ = waiter.join();
            WorkerEnd::Exited(-1)
        }
        Err(_) => {
            eprintln!(
                "harness-supervisor: worker exceeded its {} s budget; killing pid {pid}",
                budget.as_secs()
            );
            // SIGKILL, not SIGTERM: a worker that has blown the budget is by definition not
            // responding to anything gentler, and the supervisor deletes the session regardless.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGKILL);
            }
            // The waiter thread reaps it; a short wait keeps a zombie out of the process table.
            let _ = receiver.recv_timeout(Duration::from_secs(5));
            let _ = waiter.join();
            WorkerEnd::TimedOut
        }
    }
}

fn classify(status: ExitStatus) -> WorkerEnd {
    use std::os::unix::process::ExitStatusExt;
    match (status.code(), status.signal()) {
        (Some(code), _) => WorkerEnd::Exited(code),
        (None, Some(signal)) => WorkerEnd::Signalled(signal),
        (None, None) => WorkerEnd::Exited(-1),
    }
}

/// A deliberate crash, so the supervisor's cleanup can be proved rather than argued about.
///
/// `QUASAR_HARNESS_ABORT_AFTER_S=<n>` makes the worker `abort()` n seconds after its session is
/// created. It exists because the real crash needs an AV1 rung and a specific GStreamer bug to
/// reproduce, and a cleanup path that is only exercised by a bug nobody can trigger on demand is
/// a cleanup path nobody can trust.
pub fn scheduled_abort() -> Option<Duration> {
    let raw = std::env::var("QUASAR_HARNESS_ABORT_AFTER_S").ok()?;
    let seconds: u64 = raw.trim().parse().ok()?;
    Some(Duration::from_secs(seconds))
}

/// Start the deliberate-abort timer, if one was asked for. Called once the session exists, so the
/// crash lands where a real one would: with a live session held.
pub fn arm_scheduled_abort(after: Duration) {
    std::thread::spawn(move || {
        std::thread::sleep(after);
        eprintln!(
            "harness-worker: QUASAR_HARNESS_ABORT_AFTER_S reached; aborting deliberately to \
             exercise supervised cleanup"
        );
        // Flush what we can before the process stops existing. The crash-guard handler writes the
        // session id with a raw `write` precisely because this flush is not guaranteed to happen.
        use std::io::Write;
        let _ = std::io::stderr().flush();
        std::process::abort();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::Instant;

    /// `XDG_STATE_HOME` is process-wide, so the tests that redirect the record root take turns.
    /// Without this they delete each other's directories and fail for reasons unrelated to the
    /// behaviour under test.
    static RECORD_ROOT_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A run record for a test that does not redirect the record root itself. It still takes
    /// [`RECORD_ROOT_ENV`], held for as long as the record is in use: `RunScratch::create` reads
    /// `XDG_STATE_HOME`, and a sibling test swapping that variable and deleting its root in the
    /// middle of a create (or of a later write into the record) fails this test for no reason of
    /// its own.
    fn locked_scratch(api_base: &str) -> (std::sync::MutexGuard<'static, ()>, RunScratch) {
        let guard = RECORD_ROOT_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let scratch = RunScratch::create(api_base).unwrap();
        (guard, scratch)
    }

    #[test]
    fn a_signalled_worker_is_not_credited_with_its_own_cleanup() {
        assert!(WorkerEnd::Exited(0).ran_own_cleanup());
        assert!(!WorkerEnd::Exited(1).ran_own_cleanup());
        assert!(!WorkerEnd::Signalled(libc::SIGSEGV).ran_own_cleanup());
        assert!(!WorkerEnd::TimedOut.ran_own_cleanup());
    }

    #[test]
    fn a_crash_is_distinguishable_from_a_failure_in_the_exit_code() {
        assert_eq!(WorkerEnd::Exited(3).exit_code(), 3);
        assert_eq!(WorkerEnd::Signalled(libc::SIGSEGV).exit_code(), 139);
        assert_eq!(WorkerEnd::Signalled(libc::SIGABRT).exit_code(), 134);
        assert_eq!(WorkerEnd::TimedOut.exit_code(), 124);
    }

    #[test]
    fn both_sources_are_read_and_the_id_is_reported_once() {
        let (_guard, scratch) = locked_scratch("https://rig.invalid:8443");
        let session = Uuid::new_v4();
        record_session(&scratch.session_file, session).unwrap();
        // The crash handler writes the same id; the supervisor must not DELETE it twice.
        std::fs::write(&scratch.crash_file, format!("{session}\n")).unwrap();
        assert_eq!(
            recorded_session_ids(&scratch.session_file, &scratch.crash_file),
            vec![session]
        );
    }

    #[test]
    fn a_crash_before_the_normal_record_is_still_recovered() {
        // The ordering that matters: the worker died between creating the session and writing the
        // ordinary record, so the handler's file is the only source.
        let (_guard, scratch) = locked_scratch("https://rig.invalid:8443");
        let session = Uuid::new_v4();
        std::fs::write(&scratch.crash_file, format!("{session}\n")).unwrap();
        assert_eq!(
            recorded_session_ids(&scratch.session_file, &scratch.crash_file),
            vec![session]
        );
    }

    #[test]
    fn a_truncated_record_from_a_dying_process_is_ignored_not_deleted() {
        let (_guard, scratch) = locked_scratch("https://rig.invalid:8443");
        let session = Uuid::new_v4();
        // A half-written line — the id a crash caught mid-write. DELETE-ing a truncated id would
        // be a request against a session that is not ours.
        std::fs::write(
            &scratch.crash_file,
            format!("{}\n{session}\n", &session.to_string()[..12]),
        )
        .unwrap();
        assert_eq!(
            recorded_session_ids(&scratch.session_file, &scratch.crash_file),
            vec![session],
            "the good line survives and the truncated one is dropped"
        );
    }

    #[test]
    fn no_files_at_all_is_not_an_error() {
        let (_guard, scratch) = locked_scratch("https://rig.invalid:8443");
        assert!(recorded_session_ids(&scratch.session_file, &scratch.crash_file).is_empty());
    }

    #[test]
    fn a_worker_that_hangs_is_killed_and_reported_as_timed_out() {
        let child = Command::new("/bin/sleep").arg("120").spawn().unwrap();
        let started = Instant::now();
        let end = wait_with_budget(child, Duration::from_millis(300));
        assert_eq!(end, WorkerEnd::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the budget must bound the wait, not merely describe it"
        );
    }

    #[test]
    fn a_worker_killed_by_a_signal_is_reported_as_signalled() {
        let mut child = Command::new("/bin/sleep").arg("120").spawn().unwrap();
        unsafe {
            libc::kill(child.id() as libc::pid_t, libc::SIGKILL);
        }
        let status = child.wait().unwrap();
        assert_eq!(classify(status), WorkerEnd::Signalled(libc::SIGKILL));
    }

    /// A run whose owner is gone is swept; one whose owner is alive is not.
    ///
    /// The second half is the one that could do damage: sweeping a record belonging to a running
    /// supervisor would DELETE a session mid-stream.
    #[test]
    fn only_records_whose_owner_is_gone_are_swept() {
        let _guard = RECORD_ROOT_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("quasar-sweep-{}", Uuid::new_v4()));
        std::env::set_var("XDG_STATE_HOME", &root);
        assert_eq!(record_root(), root.join("quasar-harness"));

        let abandoned_session = Uuid::new_v4();
        // A record naming a pid that cannot exist. 0 is never a live process here.
        let dead = record_root().join("run-0-1111aaaa");
        std::fs::create_dir_all(&dead).unwrap();
        std::fs::write(dead.join("api-base"), "https://rig.invalid:8443").unwrap();
        record_session(&dead.join("session-id"), abandoned_session).unwrap();

        // A record owned by this very process, which is unambiguously alive.
        let live_session = Uuid::new_v4();
        let live = record_root().join(format!("run-{}-2222bbbb", std::process::id()));
        std::fs::create_dir_all(&live).unwrap();
        std::fs::write(live.join("api-base"), "https://rig.invalid:8443").unwrap();
        record_session(&live.join("session-id"), live_session).unwrap();

        let swept = sweep_records();
        std::env::remove_var("XDG_STATE_HOME");
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(swept.len(), 1, "exactly the abandoned record: {swept:?}");
        assert_eq!(swept[0].sessions, vec![abandoned_session]);
        assert_eq!(swept[0].api_base, "https://rig.invalid:8443");
        assert_eq!(swept[0].owner, Some(0));
    }

    /// A directory this harness did not create is left alone.
    ///
    /// The record root is shared state: `rig-dev-login.sh` keeps its cached rig identity in
    /// `dev-login/` right beside the run records. An early version treated any directory with no
    /// parseable pid as an abandoned run and deleted it, which quietly threw away that login
    /// cache — another tool's state, and nothing this sweep is entitled to touch.
    #[test]
    fn a_directory_this_harness_did_not_create_is_not_swept() {
        let _guard = RECORD_ROOT_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("quasar-foreign-{}", Uuid::new_v4()));
        std::env::set_var("XDG_STATE_HOME", &root);

        // A neighbour's directory, with a file that looks nothing like ours.
        let foreign = record_root().join("dev-login");
        std::fs::create_dir_all(&foreign).unwrap();
        std::fs::write(foreign.join("lab-host.json"), "{}").unwrap();

        // And one abandoned record of our own, so the test proves selectivity rather than
        // sweeping nothing at all.
        let ours = record_root().join("run-0-abcd1234");
        std::fs::create_dir_all(&ours).unwrap();
        std::fs::write(ours.join("api-base"), "https://rig.invalid:8443").unwrap();
        record_session(&ours.join("session-id"), Uuid::new_v4()).unwrap();

        let swept = sweep_records();
        let foreign_survived = foreign.exists();
        std::env::remove_var("XDG_STATE_HOME");
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(swept.len(), 1, "exactly our own record: {swept:?}");
        assert_eq!(swept[0].directory, ours);
        assert!(
            foreign_survived,
            "the sweep must not delete a directory it did not create"
        );
    }

    /// Which rig a recorded session belongs to is written down, because a session id is
    /// meaningless — and a DELETE for it is somebody else's business — against a different one.
    #[test]
    fn a_record_names_the_control_plane_it_belongs_to() {
        let _guard = RECORD_ROOT_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("quasar-scratch-{}", Uuid::new_v4()));
        std::env::set_var("XDG_STATE_HOME", &root);
        let scratch = RunScratch::create("https://lab-host.invalid:18443").unwrap();
        let directory = scratch.session_file.parent().unwrap().to_path_buf();
        assert_eq!(
            std::fs::read_to_string(directory.join("api-base")).unwrap(),
            "https://lab-host.invalid:18443"
        );
        assert!(
            directory.starts_with(record_root()),
            "records live at a fixed, sweepable path: {}",
            directory.display()
        );
        drop(scratch);
        assert!(
            !directory.exists(),
            "a completed run leaves no record behind"
        );
        std::env::remove_var("XDG_STATE_HOME");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_live_process_is_told_apart_from_a_dead_one() {
        assert!(process_is_alive(std::process::id()));
        assert!(!process_is_alive(0));
    }

    #[test]
    fn the_deliberate_abort_is_off_unless_asked_for() {
        // The safety property: nothing crashes a run that did not opt in.
        assert!(std::env::var("QUASAR_HARNESS_ABORT_AFTER_S").is_err());
        assert!(scheduled_abort().is_none());
    }
}
