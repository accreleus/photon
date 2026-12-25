//! A running device monitor that can be dropped at any moment.
//!
//! Since GStreamer 1.28 `gst_device_monitor_start` starts the providers on its own thread, and
//! `gst_device_monitor_stop` is not safe until that is over. If the provider being started when the
//! stop comes then fails, the thread unlinks a list node it never added (`monitor_thread_func` in
//! `gstdevicemonitor.c`; seen in 1.28.10, and unchanged upstream on 2026-12-25). With no provider
//! started before it, that is a NULL dereference; with one, it frees a node the stop still reads. A
//! Linux machine whose sound server is missing or does not answer is that case: a session that
//! ended as it began took the process down with it.
//!
//! The monitor says when its start is over, so [`DeviceWatch`] never stops it before that. A watch
//! dropped earlier hands the monitor to a thread that waits for it, so the drop itself never waits:
//! it runs on a worker of the session's runtime, and a sound server that hangs can take many
//! seconds to fail.

use std::sync::atomic::{AtomicBool, Ordering};

use gst::prelude::*;

pub(super) struct DeviceWatch {
    monitor: gst::DeviceMonitor,
    bus: gst::Bus,
    /// The monitor said its start is over.
    started: AtomicBool,
}

impl DeviceWatch {
    /// Watch the devices of `class`; `None` when no provider lists them.
    pub(super) fn start(class: &str) -> Option<Self> {
        let monitor = gst::DeviceMonitor::new();
        monitor.add_filter(Some(class), None)?;
        let bus = monitor.bus();
        monitor.start().ok()?;
        Some(Self {
            monitor,
            bus,
            started: AtomicBool::new(false),
        })
    }

    /// The next message the monitor posted, if any. Never blocks.
    pub(super) fn next_message(&self) -> Option<gst::Message> {
        let message = self.bus.timed_pop(gst::ClockTime::ZERO)?;
        if let gst::MessageView::DeviceMonitorStarted(_) = message.view() {
            self.started.store(true, Ordering::Relaxed);
        }
        Some(message)
    }
}

impl Drop for DeviceWatch {
    fn drop(&mut self) {
        while self.next_message().is_some() {}
        if self.started.load(Ordering::Relaxed) {
            self.monitor.stop();
            return;
        }
        // Still starting. The thread lives until the provider being started returns, with no
        // deadline: there is no safe way to stop the monitor before that. Nothing joins it, so
        // process exit does not wait for it either.
        let (monitor, bus) = (self.monitor.clone(), self.bus.clone());
        let stopper = std::thread::Builder::new()
            .name("photon-dev-stop".into())
            .spawn(move || {
                let started = [gst::MessageType::DeviceMonitorStarted];
                if bus
                    .timed_pop_filtered(gst::ClockTime::NONE, &started)
                    .is_some()
                {
                    monitor.stop();
                }
            });
        if let Err(error) = stopper {
            // Left running: GStreamer leaks its providers, which is better than the crash.
            crate::log_line!(
                "photon-gstreamer: a starting device monitor was not stopped: {error}"
            );
        }
    }
}

/// A crash in GStreamer's monitor thread is a SIGSEGV of the whole test binary, so a regression
/// shows as `cargo test` reporting the signal, not as one failed test. Every test here uses its own
/// providers and never skips; each waits until its provider is inside `start` before it drops the
/// watch (an earlier stop cancels the monitor's thread before it reaches the provider, and proves
/// nothing), and until the monitor is gone before it returns (the crash comes after the drop).
#[cfg(test)]
mod tests {
    use super::*;
    use gst::glib;
    use gst::subclass::prelude::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant}; // std-clock: native-only tests of the GStreamer device watch

    /// A device provider whose `start` returns once the test sets `RELEASED`, or after `$most` ms,
    /// and then succeeds or fails. It counts its starts and stops.
    macro_rules! test_provider {
        ($module:ident, $class:expr, $rank:expr, $most:expr, $succeeds:expr) => {
            mod $module {
                use super::*;

                pub static ENTERED: AtomicUsize = AtomicUsize::new(0);
                pub static STOPPED: AtomicUsize = AtomicUsize::new(0);
                pub static RELEASED: AtomicBool = AtomicBool::new(false);

                #[derive(Default)]
                pub struct Imp;

                #[glib::object_subclass]
                impl ObjectSubclass for Imp {
                    const NAME: &'static str = concat!("PhotonTestProvider_", stringify!($module));
                    type Type = Provider;
                    type ParentType = gst::DeviceProvider;
                }

                glib::wrapper! {
                    pub struct Provider(ObjectSubclass<Imp>)
                        @extends gst::DeviceProvider, gst::Object;
                }

                impl ObjectImpl for Imp {}
                impl GstObjectImpl for Imp {}
                impl DeviceProviderImpl for Imp {
                    fn metadata() -> Option<&'static gst::subclass::DeviceProviderMetadata> {
                        static METADATA: std::sync::OnceLock<
                            gst::subclass::DeviceProviderMetadata,
                        > = std::sync::OnceLock::new();
                        Some(METADATA.get_or_init(|| {
                            gst::subclass::DeviceProviderMetadata::new(
                                stringify!($module),
                                $class,
                                "Test",
                                "Photon",
                            )
                        }))
                    }

                    fn start(&self) -> Result<(), gst::LoggableError> {
                        ENTERED.fetch_add(1, Ordering::SeqCst);
                        let most = Instant::now() + Duration::from_millis($most);
                        while !RELEASED.load(Ordering::SeqCst) && Instant::now() < most {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        if $succeeds {
                            Ok(())
                        } else {
                            Err(gst::loggable_error!(gst::CAT_DEFAULT, "refused"))
                        }
                    }

                    fn stop(&self) {
                        STOPPED.fetch_add(1, Ordering::SeqCst);
                    }
                }

                pub fn register() {
                    super::super::super::initialize_gstreamer().unwrap();
                    gst::DeviceProvider::register(
                        None,
                        concat!("photontest", stringify!($module)),
                        $rank,
                        Provider::static_type(),
                    )
                    .unwrap();
                }
            }
        };
    }

    test_provider!(
        refusing,
        "Test/PhotonRefusing",
        gst::Rank::PRIMARY,
        3_000,
        false
    );
    test_provider!(
        hanging,
        "Test/PhotonHanging",
        gst::Rank::PRIMARY,
        1_500,
        false
    );
    test_provider!(first, "Test/PhotonTwo", gst::Rank::PRIMARY, 0, true);
    test_provider!(second, "Test/PhotonTwo", gst::Rank::SECONDARY, 3_000, false);
    test_provider!(working, "Test/PhotonWorking", gst::Rank::PRIMARY, 0, true);

    fn wait_until(what: &str, holds: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !holds() {
            assert!(Instant::now() < deadline, "never {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Start a watch of `class`, drop it while the provider behind `entered` is inside its `start`,
    /// let that provider go on (`released`; `None` leaves it to its own time), and wait until the
    /// monitor is gone.
    fn drop_during_start(class: &str, entered: &AtomicUsize, released: Option<&AtomicBool>) {
        if let Some(released) = released {
            released.store(false, Ordering::SeqCst);
        }
        let before = entered.load(Ordering::SeqCst);
        let watch = DeviceWatch::start(class).expect("the test provider is listed");
        let monitor = watch.monitor.downgrade();
        wait_until("inside the provider's start", || {
            entered.load(Ordering::SeqCst) > before
        });
        drop(watch);
        assert!(
            monitor.upgrade().is_some(),
            "the drop waited for the provider"
        );
        if let Some(released) = released {
            released.store(true, Ordering::SeqCst);
        }
        wait_until("rid of the monitor", || monitor.upgrade().is_none());
    }

    /// GStreamer's own stop does not survive this: its only provider is starting, and then fails.
    #[test]
    fn a_watch_dropped_while_its_only_provider_is_failing_does_not_crash() {
        refusing::register();
        for _ in 0..5 {
            drop_during_start(
                "Test/PhotonRefusing",
                &refusing::ENTERED,
                Some(&refusing::RELEASED),
            );
        }
        assert_eq!(refusing::ENTERED.load(Ordering::SeqCst), 5);
    }

    /// A provider that takes long to fail (a sound server that does not answer) neither crashes the
    /// process nor holds up the thread that drops the watch.
    #[test]
    fn a_provider_that_hangs_before_it_fails_holds_nothing_up() {
        hanging::register();
        drop_during_start("Test/PhotonHanging", &hanging::ENTERED, None);
    }

    /// The other half of the upstream bug: one provider runs already and the next one fails. The
    /// monitor's thread must not free the list its stop walks.
    #[test]
    fn a_running_provider_is_stopped_once_when_the_next_one_fails() {
        first::register();
        second::register();
        for round in 1..=5 {
            drop_during_start("Test/PhotonTwo", &second::ENTERED, Some(&second::RELEASED));
            assert_eq!(first::ENTERED.load(Ordering::SeqCst), round, "it ran first");
            assert_eq!(first::STOPPED.load(Ordering::SeqCst), round, "stopped once");
        }
        assert_eq!(second::STOPPED.load(Ordering::SeqCst), 0, "it never ran");
    }

    /// Once the start is over the drop stops the monitor itself, also when the message that said so
    /// was already read by the watch's owner.
    #[test]
    fn a_watch_that_has_started_is_stopped_by_its_drop() {
        working::register();
        for (round, read_first) in [(1, true), (2, false)] {
            let watch = DeviceWatch::start("Test/PhotonWorking").expect("listed");
            let started = || watch.started.load(Ordering::Relaxed);
            if read_first {
                wait_until("started", || {
                    while watch.next_message().is_some() {}
                    started()
                });
            } else {
                wait_until("started", || watch.bus.have_pending());
                assert!(!started(), "the message is still unread");
            }
            drop(watch);
            assert_eq!(working::STOPPED.load(Ordering::SeqCst), round);
        }
    }
}
