//! One start-up for a launch at a time: the lock a Photon holds from before its window until it
//! exits, so of two processes started for a game at the same moment one goes on and the other
//! gives it its request (`docs/design/frontend-integration.md`, "Photon already running").
//!
//! The lock is the system's own on an open file (`flock` on Unix), so it goes with the process
//! however that ends. The file stays; the holder writes its process id there once it can be given
//! a request. Only the macOS host uses it. Android takes `photon://` links too, but the system gives
//! them to the one activity of the one process (`singleTask`), so two never start.

use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::path::Path;

use super::fs;

/// The lock's file, in the app's own directory.
const FILE: &str = "start.lock";
/// The longest process id read.
const MAX_PID: u64 = 20;

/// Held while this value lives.
#[derive(Debug)]
pub struct StartLock(File);

impl StartLock {
    /// This process can be given a request from now on. Once.
    pub fn ready(&self) {
        if let Err(error) = write!(&self.0, "{}", std::process::id()) {
            crate::log_line!("photon: the start-up lock names no process: {error}");
        }
    }

    /// This process is quitting and takes no more requests. It keeps the lock until it is gone, so
    /// one started meanwhile waits for that and then starts itself.
    pub fn closing(&self) {
        if let Err(error) = self.0.set_len(0) {
            crate::log_line!("photon: the start-up lock still names this process: {error}");
        }
    }
}

/// Who has the lock.
#[derive(Debug)]
pub enum Held {
    /// This process, now.
    Here(StartLock),
    /// Another, by its process id while it takes requests ([`StartLock::ready`],
    /// [`StartLock::closing`]).
    There(Option<u32>),
}

/// Take the lock in `directory` (made private to the user if need be), unless another process has
/// it. Never waits.
pub fn take(directory: &Path) -> io::Result<Held> {
    fs::create_private_dir(directory)?;
    let file = fs::open_lock(&directory.join(FILE))?;
    match file.try_lock() {
        Ok(()) => {
            // The last holder's.
            file.set_len(0)?;
            Ok(Held::Here(StartLock(file)))
        }
        Err(std::fs::TryLockError::WouldBlock) => {
            let mut pid = String::new();
            file.take(MAX_PID).read_to_string(&mut pid)?;
            Ok(Held::There(pid.parse().ok()))
        }
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
}

/// What a process started for a game does next.
#[derive(Debug)]
pub enum Turn {
    /// It starts, and holds the lock (`None`: the lock could not be used, and nothing is
    /// serialised).
    Start(Option<StartLock>),
    /// The process with the lock has its request.
    HandedOver,
    /// Another process has the lock and could not be given the request.
    Failed,
}

/// Take the lock, or give the request to the process that has it. `hand_over` is asked with that
/// process's id once it is ready: whether it took the request, `None` when it is not there. The id
/// must read the same at two looks: whoever has just taken the lock clears the last holder's
/// between them. `pause` waits a moment before the next look, or returns `false` once that has gone
/// on for long enough. Should the other process end meanwhile, its lock comes free and this one
/// starts.
pub fn take_turn(
    directory: &Path,
    mut hand_over: impl FnMut(u32) -> Option<bool>,
    mut pause: impl FnMut() -> bool,
) -> Turn {
    let mut last = None;
    loop {
        match take(directory) {
            Ok(Held::Here(lock)) => return Turn::Start(Some(lock)),
            Ok(Held::There(pid)) => {
                match pid.filter(|_| pid == last).and_then(&mut hand_over) {
                    Some(true) => return Turn::HandedOver,
                    Some(false) => return Turn::Failed,
                    None => {}
                }
                last = pid;
            }
            Err(error) => {
                crate::log_line!("photon: no start-up lock: {error}");
                return Turn::Start(None);
            }
        }
        if !pause() {
            return Turn::Failed;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Barrier;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            Scratch(std::env::temp_dir().join(format!("photon-lock-{}", uuid::Uuid::new_v4())))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    // The lock is on an open file, not on a process, so these see what two processes would.

    #[test]
    fn one_holder_at_a_time_and_the_next_when_it_goes() {
        let dir = Scratch::new();
        let Held::Here(first) = take(&dir.0).unwrap() else {
            panic!("free at first");
        };
        for ready in [None, Some(std::process::id())] {
            if ready.is_some() {
                first.ready();
            }
            for _ in 0..2 {
                let Held::There(pid) = take(&dir.0).unwrap() else {
                    panic!("held");
                };
                assert_eq!(pid, ready);
            }
        }
        drop(first);
        // Not always at once: a program another test is starting has a copy of every open file
        // until it runs.
        let since = std::time::Instant::now(); // std-clock: a native test
        let next = loop {
            match take(&dir.0).unwrap() {
                Held::Here(lock) => break lock,
                Held::There(_) => assert!(since.elapsed().as_secs() < 5, "still held"),
            }
        };
        // Not the last one's id.
        assert!(matches!(take(&dir.0).unwrap(), Held::There(None)));
        drop(next);
    }

    /// The case of the review: started at the same moment, one starts and the rest hand over.
    #[test]
    fn of_many_started_together_one_starts() {
        const STARTED: usize = 8;
        let dir = Scratch::new();
        let (together, handed) = (Barrier::new(STARTED), AtomicU32::new(0));
        let started: Vec<StartLock> = std::thread::scope(|scope| {
            let runs: Vec<_> = (0..STARTED)
                .map(|_| {
                    scope.spawn(|| {
                        together.wait();
                        let turn = take_turn(
                            &dir.0,
                            |_| {
                                handed.fetch_add(1, Ordering::Relaxed);
                                Some(true)
                            },
                            || {
                                std::thread::yield_now();
                                true
                            },
                        );
                        match turn {
                            Turn::Start(lock) => {
                                let lock = lock.expect("the lock works here");
                                lock.ready();
                                Some(lock)
                            }
                            Turn::HandedOver => None,
                            Turn::Failed => panic!("nobody took it"),
                        }
                    })
                })
                .collect();
            // Kept until every thread is done, as a running app keeps it.
            runs.into_iter()
                .filter_map(|run| run.join().unwrap())
                .collect()
        });
        assert_eq!(started.len(), 1);
        assert_eq!(handed.into_inner() as usize, STARTED - 1);
    }

    /// The other one is still starting: it is waited for, and given the request once it can take
    /// it; not for ever; and once it is quitting it is given nothing, and this one starts after it.
    #[test]
    fn the_holder_is_waited_for_while_it_starts_and_while_it_quits() {
        let dir = Scratch::new();
        let Held::Here(first) = take(&dir.0).unwrap() else {
            panic!("free at first");
        };
        let mut pauses = 0;
        let three = || {
            pauses += 1;
            pauses < 3
        };
        let nobody = |_| panic!("not ready");
        assert!(matches!(take_turn(&dir.0, nobody, three), Turn::Failed));
        let mut looks = 0;
        let gets_ready = || {
            looks += 1;
            if looks == 1 {
                first.ready();
            }
            looks < 5
        };
        assert!(matches!(
            take_turn(&dir.0, |_| Some(true), gets_ready),
            Turn::HandedOver
        ));
        assert!(matches!(
            take_turn(&dir.0, |_| Some(false), || true),
            Turn::Failed
        ));
        // It is quitting: nothing more is given to it, and once it is gone this one starts.
        first.closing();
        let nobody = |_| panic!("it is quitting");
        assert!(matches!(take_turn(&dir.0, nobody, || false), Turn::Failed));
        let mut first = Some(first);
        let it_ends = || {
            first = None;
            true
        };
        assert!(matches!(
            take_turn(&dir.0, nobody, it_ends),
            Turn::Start(Some(_))
        ));
    }

    /// The file still names the last holder, which ended without clearing it, when the next one has
    /// just taken the lock: the request goes to the next one, once that has named itself.
    #[test]
    fn a_request_goes_to_the_holder_and_not_to_the_last_one() {
        let dir = Scratch::new();
        fs::create_private_dir(&dir.0).unwrap();
        let path = dir.0.join(FILE);
        std::fs::write(&path, "4242").unwrap();
        let file = fs::open_lock(&path).unwrap();
        file.try_lock().unwrap();
        let holder = StartLock(file);
        let mut looks = 0;
        let next = || {
            looks += 1;
            match looks {
                1 => holder.closing(), // the rest of its `take`
                2 => holder.ready(),
                _ => {}
            }
            looks < 5
        };
        let mut asked = Vec::new();
        let give = |pid| {
            asked.push(pid);
            Some(true)
        };
        assert!(matches!(take_turn(&dir.0, give, next), Turn::HandedOver));
        assert_eq!(asked, [std::process::id()]);
    }

    /// A lock that cannot be used never keeps Photon from starting.
    #[test]
    fn without_a_lock_it_starts() {
        let dir = Scratch::new();
        std::fs::write(&dir.0, "a file where the directory goes").unwrap();
        let turn = take_turn(&dir.0, |_| panic!("nobody to ask"), || panic!("no wait"));
        assert!(matches!(turn, Turn::Start(None)));
        std::fs::remove_file(&dir.0).unwrap();
    }
}
