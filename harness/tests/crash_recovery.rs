//! The end this whole mechanism exists for: a process that dies without running any of its own
//! cleanup still tells the supervisor which session it was holding.
//!
//! It has to be an out-of-process test, because the behaviour under test *is* the process dying.
//! The test re-executes its own binary with a single test selected and an environment that turns
//! that test into a deliberate crash, then inspects what the corpse left behind.

use std::path::Path;
use std::process::Command;

use quasar_harness::supervisor::{recorded_session_ids, RunScratch};
use uuid::Uuid;

const CRASH_FILE: &str = "QUASAR_TEST_CRASH_FILE";
const CRASH_SESSION: &str = "QUASAR_TEST_CRASH_SESSION";

/// The child. Inert unless the parent below asks for it, so an ordinary `cargo test` run does not
/// abort itself.
#[test]
fn deliberate_crash_child() {
    let (Ok(path), Ok(session)) = (std::env::var(CRASH_FILE), std::env::var(CRASH_SESSION)) else {
        return;
    };
    let session = Uuid::parse_str(&session).expect("the parent passes a valid uuid");

    quasar_harness::crash_guard::install(Path::new(&path)).expect("crash guard must install");
    quasar_harness::crash_guard::arm(session);

    // Stands in for `libgstapplemedia` dereferencing null. What matters is not which fatal signal
    // it is but that the process ends without unwinding: no `Drop`, no lease, no handler of ours
    // except the one under test.
    std::process::abort();
}

#[test]
fn a_worker_that_aborts_mid_session_still_names_the_session_it_held() {
    let scratch = RunScratch::create("https://rig.invalid:8443").expect("scratch files");
    let session = Uuid::new_v4();

    let output = Command::new(std::env::current_exe().expect("test binary path"))
        .args(["--exact", "deliberate_crash_child", "--nocapture"])
        .env(CRASH_FILE, &scratch.crash_file)
        .env(CRASH_SESSION, session.to_string())
        .output()
        .expect("the child must start");

    use std::os::unix::process::ExitStatusExt;
    assert_eq!(
        output.status.signal(),
        Some(libc::SIGABRT),
        "the child must really die of a signal — a test that exits normally proves nothing \
         about the path this guards"
    );
    assert_eq!(
        output.status.code(),
        None,
        "a signalled process has no exit status, which is exactly why the supervisor cannot rely \
         on one"
    );

    assert_eq!(
        recorded_session_ids(&scratch.session_file, &scratch.crash_file),
        vec![session],
        "the supervisor must be able to find the session a crashed worker was holding"
    );
}

#[test]
fn a_worker_that_exits_cleanly_leaves_nothing_to_delete() {
    // The other half of the contract, and the one that keeps the supervisor from issuing DELETEs
    // against sessions that were never in trouble: no crash, no record.
    let scratch = RunScratch::create("https://rig.invalid:8443").expect("scratch files");

    let output = Command::new(std::env::current_exe().expect("test binary path"))
        .args(["--exact", "deliberate_crash_child", "--nocapture"])
        .output()
        .expect("the child must start");

    assert!(
        output.status.success(),
        "the child is inert without the env"
    );
    assert!(recorded_session_ids(&scratch.session_file, &scratch.crash_file).is_empty());
}

// --- interrupts ------------------------------------------------------------------------------

const INTERRUPT_MODE: &str = "QUASAR_TEST_INTERRUPT_MODE";

/// The descriptor the child reports readiness on. Inherited across exec by `pre_exec` below.
const READY_FD: libc::c_int = 3;

/// These three tests each signal a whole process group, and one of them asserts that a process is
/// still alive shortly afterwards. Run in parallel with the rest of the suite under load, they
/// were flaky — so they take turns. The lock is about scheduler pressure, not correctness of the
/// code under test.
static GROUP_SIGNAL_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serially() -> std::sync::MutexGuard<'static, ()> {
    GROUP_SIGNAL_TESTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The child for the interrupt tests. Inert unless a mode is set.
///
/// It puts itself in its own process group first, so the parent can send a *real* process-group
/// SIGINT — the thing Ctrl-C actually does — without signalling the test runner along with it.
/// Then it reports readiness on [`READY_FD`], because everything the parent is about to do
/// depends on that setup having happened and a sleep is not a synchronisation primitive.
#[test]
fn interrupt_disposition_child() {
    let Ok(mode) = std::env::var(INTERRUPT_MODE) else {
        return;
    };
    // Checked, not attempted: everything the parent does next signals *the group*, so a child
    // that failed to become its own group leader would take the parent's group with it — which
    // on a test runner means signalling the runner.
    assert_eq!(
        unsafe { libc::setpgid(0, 0) },
        0,
        "setpgid failed: {}",
        std::io::Error::last_os_error()
    );
    match mode.as_str() {
        // The supervisor: deaf to Ctrl-C, so it outlives the worker that receives it.
        "ignore" => quasar_harness::supervisor::ignore_interrupt(),
        // The worker: inherits the supervisor's SIG_IGN across exec and must undo it, or Ctrl-C
        // would do nothing and the session would run to its full duration.
        "inherit-then-accept" => {
            quasar_harness::supervisor::ignore_interrupt();
            quasar_harness::supervisor::accept_interrupt();
        }
        _ => {}
    }

    // Announced only now: the process group exists and the disposition is final, so a signal
    // arriving after this byte tests what the parent means it to test.
    let ready = b"r";
    let written = unsafe { libc::write(READY_FD, ready.as_ptr() as *const libc::c_void, 1) };
    assert_eq!(
        written,
        1,
        "could not report readiness on fd {READY_FD}: {}",
        std::io::Error::last_os_error()
    );
    unsafe {
        libc::close(READY_FD);
    }

    // Long enough for the parent to signal and check, short enough not to wedge a test run.
    std::thread::sleep(std::time::Duration::from_secs(10));
}

/// Spawn the child and block until it says it is ready, or give up after five seconds.
///
/// The previous version slept 400 ms and hoped. That is fine on an idle machine and not fine
/// under a parallel `cargo test`, where the child may not have reached `setpgid` yet: the
/// parent's `kill(-pid)` then fails, or worse, lands before the disposition is set. Three
/// reviewers hit it. A readiness byte removes the guess; the deadline keeps a wedged child from
/// hanging the suite.
fn spawn_interrupt_child(mode: &str) -> std::process::Child {
    use std::os::unix::process::CommandExt;

    let mut fds: [libc::c_int; 2] = [0; 2];
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0, "pipe");
    let (read_fd, write_fd) = (fds[0], fds[1]);

    // `libc::pipe` leaves both ends inheritable. That matters twice over: an inherited *read* end
    // in the child would keep the pipe open after the child died, turning a crash into a
    // five-second stall; and any other process this test suite spawns would inherit both. The
    // `dup2` in `pre_exec` clears FD_CLOEXEC on the copy it makes, which is exactly the one
    // descriptor that should cross the exec.
    for fd in [read_fd, write_fd] {
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        assert!(flags >= 0, "F_GETFD: {}", std::io::Error::last_os_error());
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) },
            0,
            "F_SETFD: {}",
            std::io::Error::last_os_error()
        );
    }

    let mut command = Command::new(std::env::current_exe().expect("test binary path"));
    command
        // No `--nocapture`: the child's output goes nowhere useful (both streams are null) and
        // libtest's capture is what keeps a panicking child from interleaving into this run's
        // output.
        .args(["--exact", "interrupt_disposition_child"])
        .env(INTERRUPT_MODE, mode)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    unsafe {
        // `dup2` clears FD_CLOEXEC on the new descriptor, which is what carries the write end
        // across the exec into the child as READY_FD.
        //
        // The ordering matters more than it looks. `libc::pipe` hands back the two lowest free
        // descriptors, so on a quiet process they are 3 and 4 — and 3 is READY_FD. Closing
        // `read_fd` before checking that is how the first attempt broke: `dup2(4, 3)` had just
        // put the write end on 3, and `close(read_fd)` then closed it again, leaving the child
        // with nothing to report on and the parent waiting out its whole deadline.
        command.pre_exec(move || {
            if write_fd != READY_FD {
                if libc::dup2(write_fd, READY_FD) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                libc::close(write_fd);
            }
            // If read_fd *was* READY_FD, the dup2 above already closed it.
            if read_fd != READY_FD {
                libc::close(read_fd);
            }
            Ok(())
        });
    }
    let child = command.spawn().expect("the child must start");

    // The parent's copy of the write end must go, or the read below never sees EOF when the
    // child dies before writing — turning a crashed child into a five-second stall.
    unsafe {
        libc::close(write_fd);
    }

    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut byte = [0u8; 1];
        // Retry on EINTR: a signal delivered to this process while the read is blocked is not an
        // answer about the child, and treating it as one would fail the test for the wrong
        // reason — in a suite whose whole subject is signals.
        let read = loop {
            let result = unsafe { libc::read(read_fd, byte.as_mut_ptr() as *mut libc::c_void, 1) };
            if result < 0
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
            {
                continue;
            }
            break result;
        };
        unsafe {
            libc::close(read_fd);
        }
        let _ = sender.send(read);
    });

    // Every path out of here except success kills the child first. A panic unwinds past the
    // caller's cleanup, and a stranded child sleeps for ten seconds holding its own process
    // group — which the next test in the file will then signal.
    let mut child = child;
    let outcome = receiver.recv_timeout(std::time::Duration::from_secs(5));
    let failure = match outcome {
        Ok(1) => return child,
        Ok(0) => "the child exited before reporting readiness".to_owned(),
        Ok(other) => format!("unexpected readiness read: {other}"),
        Err(_) => "the child did not report readiness within 5s".to_owned(),
    };
    let _ = child.kill();
    let _ = child.wait();
    panic!("{failure}");
}

/// Signal the child's whole process group, the way a terminal does on Ctrl-C.
fn interrupt_group(child: &std::process::Child) {
    unsafe {
        assert_eq!(
            libc::kill(-(child.id() as libc::pid_t), libc::SIGINT),
            0,
            "the child must be its own process group leader"
        );
    }
}

#[test]
fn a_supervisor_survives_the_interrupt_that_stops_its_worker() {
    // The bug this closes: Ctrl-C reaches the whole foreground process group, so an unprotected
    // supervisor died alongside the worker — orphaning the session it exists to delete.
    let _serial = serially();
    let mut child = spawn_interrupt_child("ignore");
    interrupt_group(&child);
    std::thread::sleep(std::time::Duration::from_millis(400));

    assert!(
        child.try_wait().expect("try_wait").is_none(),
        "the supervisor must still be running after a process-group SIGINT"
    );

    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn a_worker_still_dies_of_the_interrupt_it_inherited_deafness_to() {
    // The other half: SIG_IGN survives exec, so a worker that did not reset it would ignore
    // Ctrl-C entirely and hold its session for the full run.
    use std::os::unix::process::ExitStatusExt;

    let _serial = serially();
    let mut child = spawn_interrupt_child("inherit-then-accept");
    interrupt_group(&child);
    let status = child.wait().expect("wait");

    assert_eq!(
        status.signal(),
        Some(libc::SIGINT),
        "a worker must remain interruptible after resetting the inherited SIG_IGN"
    );
}

#[test]
fn an_unprotected_process_dies_of_a_group_interrupt() {
    // The control. Without it the test above proves only that the child was alive, not that the
    // signal was delivered at all.
    use std::os::unix::process::ExitStatusExt;

    let _serial = serially();
    let mut child = spawn_interrupt_child("default");
    interrupt_group(&child);
    let status = child.wait().expect("wait");

    assert_eq!(status.signal(), Some(libc::SIGINT));
}
