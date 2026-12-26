//! Storage changes that must happen on this Mac whatever a runtime does.
//!
//! A runtime's worker drops every job still queued once its shutdown begins (`runtime.rs`), which
//! is right for a launch or a capability report but wrong for "forget this sign-in": Sign out
//! followed quickly by Change server or quit would leave the token in the Keychain, and the next
//! launch would sign straight back in. Removing a server is the same. So those vault writes run
//! here, on one thread of their own, in the order they were asked for, and quitting waits
//! (bounded) for the queue to drain instead of dropping it.
//!
//! A job is never run on the caller's thread (the UI thread): if the storage thread could not be
//! started, or quitting has begun, the job is refused, logged, and the caller is told.

use quasar_client_core::sync::Mutex;
use quasar_client_core::timing::{Duration, Instant};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::PoisonError;

type Job = Box<dyn FnOnce() + Send>;

/// A job that was not queued, and was not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused(pub &'static str);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

pub struct LocalJobs {
    /// `None` once `close` has been called, or when the thread could not be started: nothing
    /// new is taken.
    jobs: Mutex<Option<mpsc::Sender<Job>>>,
    finished: Mutex<mpsc::Receiver<()>>,
}

impl LocalJobs {
    pub fn start() -> Self {
        let (jobs, inbox) = mpsc::channel::<Job>();
        let (finished_tx, finished) = mpsc::channel::<()>();
        let spawned = quasar_client_core::thread::Builder::new()
            .name("photon-storage".into())
            .spawn(move || {
                for job in inbox {
                    job();
                }
                let _ = finished_tx.send(());
            });
        let jobs = match spawned {
            Ok(_) => Some(jobs),
            Err(error) => {
                crate::log_line!(
                    "photon: no storage thread ({error}); storage changes are refused"
                );
                None
            }
        };
        LocalJobs {
            jobs: Mutex::new(jobs),
            finished: Mutex::new(finished),
        }
    }

    /// As if the storage thread could not be started.
    #[cfg(test)]
    fn without_thread() -> Self {
        let (_, finished) = mpsc::channel::<()>();
        LocalJobs {
            jobs: Mutex::new(None),
            finished: Mutex::new(finished),
        }
    }

    /// Queue `job` on the storage thread. Refused (and dropped unrun, never run here) when the
    /// thread could not be started or quitting has begun.
    pub fn run(&self, job: impl FnOnce() + Send + 'static) -> Result<(), Refused> {
        let jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        let refused = match jobs.as_ref() {
            Some(sender) => match sender.send(Box::new(job)) {
                Ok(()) => return Ok(()),
                Err(_) => Refused("the storage thread has stopped"),
            },
            None => Refused("storage changes are not being taken (no storage thread, or quitting)"),
        };
        crate::log_line!("photon: a storage change was dropped: {refused}");
        Err(refused)
    }

    /// Stop taking jobs; those already queued still run. Never blocks.
    pub fn close(&self) {
        self.jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }

    /// Wait at most `budget` for every job queued so far to run, and go on taking jobs. Returns
    /// whether they all ran in time; `false` too when nothing can be queued (no storage thread, or
    /// quitting has begun).
    pub fn flush(&self, budget: Duration) -> bool {
        self.mark()
            .is_some_and(|done| quasar_client_core::thread::recv_timeout(&done, budget).is_ok())
    }

    /// Queue a marker behind every job queued so far: the receiver hears once they have all run,
    /// and can be waited on from any thread. `None` when nothing can be queued (no storage thread,
    /// or quitting has begun). For an app about to be suspended (`AppModel::entered_background`),
    /// which waits off the UI thread.
    pub fn mark(&self) -> Option<mpsc::Receiver<()>> {
        let (done_tx, done) = mpsc::channel::<()>();
        self.run(move || {
            let _ = done_tx.send(());
        })
        .ok()
        .map(|()| done)
    }

    /// Stop taking jobs, let every queued one run, and wait at most `budget` for that. Returns
    /// whether the queue drained in time. For quitting only.
    pub fn finish(&self, budget: Duration) -> bool {
        self.close();
        let finished = self.finished.lock().unwrap_or_else(PoisonError::into_inner);
        match quasar_client_core::thread::recv_timeout(&finished, budget) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => true,
            Err(RecvTimeoutError::Timeout) => false,
        }
    }
}

// --- quitting ------------------------------------------------------------------------------------

/// How long quitting on macOS waits for queued storage changes (a sign-out, a removal) to reach
/// the Keychain.
pub const STORAGE_EXIT_WAIT: Duration = Duration::from_secs(5);

/// How long an app leaving the foreground waits for queued storage changes.
pub const BACKGROUND_STORAGE_WAIT: Duration = Duration::from_secs(2);

/// What quitting waits for first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitOrder {
    /// The storage queue, then the sessions (macOS): a sign-out reaching the Keychain matters
    /// most, and there is time for both.
    StorageFirst,
    /// The sessions, then the storage queue (iOS and tvOS): the system gives a terminating app
    /// about five seconds, and a session left running holds the host's encoder for everyone.
    SessionsFirst,
}

/// How long quitting may wait on the UI thread, and in which order. Supplied by the platform
/// (`model::Lifecycle`), because the platform's own limit is what bounds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuitBudget {
    pub order: QuitOrder,
    pub storage: Duration,
    pub sessions: Duration,
}

impl QuitBudget {
    /// macOS: 5 s for the storage queue, then 12 s for the sessions (`runtime::EXIT_WAIT`), as
    /// quitting always waited. Nothing kills a quitting Mac app on a timer.
    pub const MACOS: QuitBudget = QuitBudget {
        order: QuitOrder::StorageFirst,
        storage: STORAGE_EXIT_WAIT,
        sessions: crate::runtime::EXIT_WAIT,
    };

    /// iOS and tvOS: `sceneDidDisconnect` / `applicationWillTerminate` have about 5 s before the
    /// system kills the process, on the main thread. The session's release first, 2 s (one
    /// `DELETE` on a working network is well under a second; core's teardown is bounded at 10 s,
    /// which there is no time for), then the storage queue, 1 s (a queued Keychain delete takes
    /// milliseconds): 3 s of waiting in all, of the roughly 5 s the system allows.
    pub const MOBILE: QuitBudget = QuitBudget {
        order: QuitOrder::SessionsFirst,
        storage: Duration::from_secs(1),
        sessions: Duration::from_secs(2),
    };

    /// The longest quitting can wait.
    pub fn total(&self) -> Duration {
        self.storage + self.sessions
    }
}

/// How long leaving the foreground may wait, off the UI thread, inside the host's background task
/// (`UIApplication.beginBackgroundTask`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackgroundBudget {
    /// For the session on screen to be released (its `Stop` handled on the worker).
    pub session: Duration,
    /// Then for the storage queue, which has been draining meanwhile.
    pub storage: Duration,
}

impl BackgroundBudget {
    /// 3 s for the session, then 2 s for storage: 5 s at most. A background task is granted on
    /// the order of 30 s on current iOS and tvOS (and the system warns before it expires); 5 s
    /// stays well inside that, and inside the few seconds an app gets even without one.
    pub const MOBILE: BackgroundBudget = BackgroundBudget {
        session: Duration::from_secs(3),
        storage: BACKGROUND_STORAGE_WAIT,
    };

    pub fn total(&self) -> Duration {
        self.session + self.storage
    }
}

/// A player runtime ending its session at quit.
pub trait EndsSession {
    /// Wait at most `budget` for the session's teardown. Returns whether it finished.
    fn wait_finished(&self, budget: Duration) -> bool;
}

/// What quitting waited for and did not see finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quit {
    pub storage_drained: bool,
    pub sessions_left: usize,
}

/// Wait for the storage queue and for the sessions, each within its own budget and in the
/// budget's order: the worst case is `budget.total()`.
///
/// Every teardown is already running on its own thread when this is called, and keeps running
/// while the storage queue is waited for. But a teardown can only start once its worker's
/// current job returns, and that job may be waiting on the same Keychain a slow storage change
/// holds. So the second wait's budget is counted from when the first ends, not from the start: a
/// slow Keychain call cannot use up the time a session has to end on the host, nor a slow host
/// the time a sign-out has to reach the Keychain.
pub fn wind_down<'a, S: EndsSession + ?Sized + 'a>(
    local: &LocalJobs,
    sessions: impl IntoIterator<Item = &'a S>,
    budget: QuitBudget,
) -> Quit {
    let wait_sessions = |sessions: Vec<&'a S>| {
        let deadline = Instant::now() + budget.sessions;
        sessions
            .into_iter()
            .filter(|session| {
                !session.wait_finished(deadline.saturating_duration_since(Instant::now()))
            })
            .count()
    };
    let sessions: Vec<&'a S> = sessions.into_iter().collect();
    let (storage_drained, sessions_left) = match budget.order {
        QuitOrder::StorageFirst => {
            let storage_drained = local.finish(budget.storage);
            (storage_drained, wait_sessions(sessions))
        }
        QuitOrder::SessionsFirst => {
            let sessions_left = wait_sessions(sessions);
            (local.finish(budget.storage), sessions_left)
        }
    };
    Quit {
        storage_drained,
        sessions_left,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    use super::*;

    /// `flush` waits for what was queued before it, and the thread goes on taking jobs.
    #[test]
    fn flush_waits_for_queued_jobs_and_keeps_taking_more() {
        let jobs = LocalJobs::start();
        let ran = Arc::new(AtomicU32::new(0));
        let slow = Arc::clone(&ran);
        jobs.run(move || {
            std::thread::sleep(Duration::from_millis(200));
            slow.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
        assert!(jobs.flush(Duration::from_secs(5)));
        assert_eq!(
            ran.load(Ordering::SeqCst),
            1,
            "flush returned before the job ran"
        );
        let next = Arc::clone(&ran);
        jobs.run(move || {
            next.fetch_add(1, Ordering::SeqCst);
        })
        .expect("still taking jobs");
        assert!(jobs.flush(Duration::from_secs(5)));
        assert_eq!(ran.load(Ordering::SeqCst), 2);
        // Bounded: a job longer than the budget is not waited out.
        jobs.run(|| std::thread::sleep(Duration::from_millis(500)))
            .unwrap();
        assert!(!jobs.flush(Duration::from_millis(50)));
        // Nothing to wait on once quitting has begun.
        assert!(jobs.finish(Duration::from_secs(5)));
        assert!(!jobs.flush(Duration::from_millis(50)));
    }

    #[test]
    fn queued_jobs_run_in_order_before_finish_returns() {
        let jobs = LocalJobs::start();
        let seen = Arc::new(Mutex::new(Vec::new()));
        for n in 0..3 {
            let seen = Arc::clone(&seen);
            jobs.run(move || {
                std::thread::sleep(Duration::from_millis(20));
                seen.lock().unwrap().push(n);
            })
            .unwrap();
        }
        assert!(jobs.finish(Duration::from_secs(5)));
        assert_eq!(*seen.lock().unwrap(), [0, 1, 2]);
    }

    /// After `finish`, or with no storage thread, a job is refused and never run on the caller's
    /// thread (the UI thread, which must not wait on the Keychain).
    #[test]
    fn a_job_is_never_run_on_the_caller() {
        let started = LocalJobs::start();
        assert!(started.finish(Duration::from_secs(5)));
        let unstarted = LocalJobs::without_thread();
        for jobs in [started, unstarted] {
            let ran = Arc::new(AtomicU32::new(0));
            let flag = Arc::clone(&ran);
            let outcome = jobs.run(move || {
                flag.fetch_add(1, Ordering::SeqCst);
            });
            assert!(outcome.is_err(), "the caller was not told");
            assert_eq!(ran.load(Ordering::SeqCst), 0, "ran on the caller");
        }
    }

    /// A session whose teardown can only start once the Keychain is free, with a storage change
    /// holding the Keychain for longer than the storage budget.
    struct WaitsForKeychain(Mutex<mpsc::Receiver<()>>);

    impl EndsSession for WaitsForKeychain {
        fn wait_finished(&self, budget: Duration) -> bool {
            self.0.lock().unwrap().recv_timeout(budget).is_ok()
        }
    }

    #[test]
    fn a_slow_keychain_call_does_not_use_up_the_sessions_time_at_quit() {
        let keychain = Arc::new(Mutex::new(()));
        let local = LocalJobs::start();
        let (holding_tx, holding) = mpsc::channel();
        let held = Arc::clone(&keychain);
        local
            .run(move || {
                let _keychain = held.lock().unwrap();
                holding_tx.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(2700));
            })
            .unwrap();
        holding.recv().unwrap();
        // The session's worker: blocked on the Keychain, then 300 ms of teardown, so it ends 3 s
        // after quitting begins. Its time runs from 2 s to 4 s. Counted from the start of quitting
        // it would be over at 2 s.
        let (done_tx, done) = mpsc::channel();
        let waiting = Arc::clone(&keychain);
        std::thread::spawn(move || {
            drop(waiting.lock().unwrap());
            std::thread::sleep(Duration::from_millis(300));
            let _ = done_tx.send(());
        });
        let session = WaitsForKeychain(Mutex::new(done));

        let quit = wind_down(
            &local,
            [&session],
            QuitBudget {
                order: QuitOrder::StorageFirst,
                storage: Duration::from_secs(2),
                sessions: Duration::from_secs(2),
            },
        );
        assert!(
            !quit.storage_drained,
            "the storage change outlasted its budget"
        );
        assert_eq!(quit.sessions_left, 0, "the session was given no time");
    }

    /// A session whose teardown never ends.
    struct NeverEnds(mpsc::Receiver<()>);

    impl EndsSession for NeverEnds {
        fn wait_finished(&self, budget: Duration) -> bool {
            self.0.recv_timeout(budget).is_ok()
        }
    }

    /// A session that has ended when it is waited for, and notes whether the storage queue was
    /// still open then: quitting closes the queue as soon as it turns to it.
    struct NotesTheQueue<'a> {
        local: &'a LocalJobs,
        open: Cell<Option<bool>>,
    }

    impl EndsSession for NotesTheQueue<'_> {
        fn wait_finished(&self, _: Duration) -> bool {
            self.open.set(Some(self.local.run(|| {}).is_ok()));
            true
        }
    }

    /// How late a quit may come back here, beyond its budget. A wait ends late on a busy machine
    /// (a hosted runner was 305 ms late, #432). Under a second, so that a quit that takes a second
    /// too long still fails; and the mobile budget's 3 s with it stay clearly inside the about
    /// 5 s that iOS and tvOS allow ([`QuitBudget::MOBILE`]).
    const LATE: Duration = Duration::from_millis(900);

    /// A storage job that holds the queue for `hold`.
    fn hold_storage(local: &LocalJobs, hold: Duration) {
        local.run(move || std::thread::sleep(hold)).unwrap();
    }

    /// iOS and tvOS: quitting with a session that never ends and a storage change that never
    /// finishes returns within the mobile budget (3 s, inside the ~5 s the system allows), and the
    /// session is waited for first: before the storage queue is closed.
    #[test]
    fn the_mobile_quit_budget_is_honoured_session_first() {
        let budget = QuitBudget::MOBILE;
        assert_eq!(budget.order, QuitOrder::SessionsFirst);
        assert!(
            budget.total() <= Duration::from_secs(3),
            "{:?}",
            budget.total()
        );

        let local = LocalJobs::start();
        hold_storage(&local, Duration::from_secs(30));
        let (_never, never) = mpsc::channel();
        let stuck = NeverEnds(never);
        let started = Instant::now();
        let quit = wind_down(&local, [&stuck], budget);
        let took = started.elapsed();
        assert_eq!(
            quit,
            Quit {
                storage_drained: false,
                sessions_left: 1
            }
        );
        assert!(
            took <= budget.total() + LATE,
            "quitting took {took:?}, over the mobile budget"
        );

        let local = LocalJobs::start();
        hold_storage(&local, Duration::from_secs(30));
        let session = NotesTheQueue {
            local: &local,
            open: Cell::new(None),
        };
        let quit = wind_down(&local, [&session], budget);
        assert_eq!(
            session.open.get(),
            Some(true),
            "the session was not waited for first"
        );
        assert_eq!(
            quit,
            Quit {
                storage_drained: false,
                sessions_left: 0
            }
        );
    }

    /// macOS keeps exactly what quitting always waited: 5 s for storage, then 12 s for the
    /// sessions.
    #[test]
    fn the_macos_quit_budget_is_unchanged() {
        assert_eq!(
            QuitBudget::MACOS,
            QuitBudget {
                order: QuitOrder::StorageFirst,
                storage: Duration::from_secs(5),
                sessions: Duration::from_secs(12),
            }
        );
    }
}
