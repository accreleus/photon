//! Small platform-lifecycle invariants shared with host-runnable regressions,
//! and what the activity's life means for the app ([`Activity`]).
//!
//! Nothing here is Android's, and the file stands alone, so its tests run on any
//! host.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// What Android did to the activity, its window and its surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityEvent {
    Started,
    Resumed,
    Paused,
    Stopped,
    FocusGained,
    FocusLost,
    SurfaceCreated,
    SurfaceLost,
    LowMemory,
    Destroyed,
}

/// What that changed for the app. Always nested: an app is shown before it is
/// activated and deactivated before it is hidden, and none comes twice in a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppChange {
    /// On screen: from the start of the activity to its stop.
    Shown,
    /// In front and with the input focus.
    Activated,
    /// Not in front, or without the focus: a dialog, the notification shade,
    /// the other half of a split screen. The app may still be on screen.
    Deactivated,
    /// Off screen: the home screen, another app, the lock screen.
    Hidden,
    /// Android is short of memory.
    LowMemory,
}

/// The activity's state, followed from its events.
#[derive(Debug, Default)]
pub struct Activity {
    /// Any start or stop was heard. A surface that comes before one belongs to
    /// an activity that started before anybody listened.
    heard: bool,
    shown: bool,
    resumed: bool,
    focused: bool,
    active: bool,
}

impl Activity {
    /// Follows `event`, and says what it changed, in order.
    pub fn apply(&mut self, event: ActivityEvent) -> Vec<AppChange> {
        let (was_shown, was_active) = (self.shown, self.active);
        match event {
            ActivityEvent::Started => {
                self.heard = true;
                self.shown = true;
            }
            ActivityEvent::Resumed => {
                self.heard = true;
                self.shown = true;
                self.resumed = true;
            }
            ActivityEvent::Paused => self.resumed = false,
            ActivityEvent::Stopped | ActivityEvent::Destroyed => {
                self.heard = true;
                self.shown = false;
                self.resumed = false;
            }
            ActivityEvent::FocusGained => self.focused = true,
            ActivityEvent::FocusLost => self.focused = false,
            ActivityEvent::SurfaceCreated => self.shown |= !self.heard,
            ActivityEvent::SurfaceLost => {}
            ActivityEvent::LowMemory => return vec![AppChange::LowMemory],
        }
        self.active = self.shown && self.resumed && self.focused;
        let mut changes = Vec::new();
        if was_active && !self.active {
            changes.push(AppChange::Deactivated);
        }
        if was_shown != self.shown {
            changes.push(if self.shown {
                AppChange::Shown
            } else {
                AppChange::Hidden
            });
        }
        if !was_active && self.active {
            changes.push(AppChange::Activated);
        }
        changes
    }

    /// The activity is on screen, so frames are worth drawing: also without the
    /// focus, and while paused beside another app or under a dialog.
    pub fn shown(&self) -> bool {
        self.shown
    }

    /// The activity is in front and has the input focus.
    pub fn active(&self) -> bool {
        self.active
    }
}

/// The events not acted on yet, oldest first.
///
/// The glue reports them inside its poll, where nothing may be done about them,
/// and one poll or several may bring any number before the event loop gets to
/// them. They used to be a flag for each kind, acted on in a fixed order, so a
/// pause that came after a resume was undone by it.
#[derive(Debug, Default)]
pub struct ActivityQueue(VecDeque<ActivityEvent>);

impl ActivityQueue {
    pub fn push(&mut self, event: ActivityEvent) {
        self.0.push_back(event);
    }

    pub fn pop(&mut self) -> Option<ActivityEvent> {
        self.0.pop_front()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The software keyboard, as the window's insets show it.
///
/// The app asks for the keyboard and is not told when its user closes it.
#[derive(Debug, Default)]
pub struct SoftwareKeyboard {
    up: bool,
    gone: Option<Instant>,
}

impl SoftwareKeyboard {
    /// `const`, for a static.
    pub const fn new() -> Self {
        SoftwareKeyboard {
            up: false,
            gone: None,
        }
    }

    /// The insets came, which they do for other reasons too. Whether the keyboard
    /// came or went.
    pub fn reported(&mut self, up: bool, now: Instant) -> bool {
        if self.up == up {
            return false;
        }
        self.up = up;
        self.gone = (!up).then_some(now);
        true
    }

    /// When it last went: none while it is up, and none if it never was.
    pub fn gone(&self) -> Option<Instant> {
        self.gone
    }
}

/// Whether the window has a surface to draw on, and whether the app was started.
///
/// Two facts, not one: the first surface may be gone again, or replaced, before
/// the app got to start on it, and the start must then wait for the next one. It
/// happens once, however many surfaces come after it.
#[derive(Debug, Default)]
pub struct Startup {
    surface: bool,
    started: bool,
}

impl Startup {
    /// The window exists and is bound to a surface that is there.
    pub fn surface_bound(&mut self) {
        self.surface = true;
    }

    pub fn surface_lost(&mut self) {
        self.surface = false;
    }

    pub fn has_surface(&self) -> bool {
        self.surface
    }

    /// Whether to start the app now: true once, the first time the activity is
    /// on screen (`shown`) with a surface.
    pub fn take_start(&mut self, shown: bool) -> bool {
        let start = shown && self.surface && !self.started;
        self.started |= start;
        start
    }

    /// The app has started and the window has a surface, so a frame can be drawn.
    pub fn ready(&self) -> bool {
        self.started && self.surface
    }

    /// Whether the event loop runs at the frame rate, for a frame somebody asked
    /// for (`demand`). Not while none can be drawn: the demand is kept, and the
    /// loop sleeps until the event that brings the surface or the activity back.
    pub fn pumps(&self, shown: bool, demand: bool) -> bool {
        shown && demand && self.ready()
    }
}

/// How many events one [`drain`] reads at most, so that a flood of them cannot
/// hold the event loop.
pub const DRAIN_AT_MOST: usize = 64;

/// Calls `poll` until it answers that nothing came.
pub fn drain(mut poll: impl FnMut() -> bool) {
    for _ in 0..DRAIN_AT_MOST {
        if !poll() {
            return;
        }
    }
}

/// The first frame on each surface, which the activity waits for before the system may
/// take the launch screen away.
///
/// Surfaces are numbered by the activity: by the time a frame is heard of there, its
/// surface may be gone and another, still empty, in its place.
#[derive(Debug, Default)]
pub struct FirstFrame {
    /// The surface nothing was drawn on yet.
    empty: Option<i32>,
    drawn: Option<i32>,
}

impl FirstFrame {
    /// Surface `number` came. What was drawn on the one before says nothing about it.
    pub fn surface(&mut self, number: i32) {
        self.empty = Some(number);
        self.drawn = None;
    }

    /// A frame was drawn.
    pub fn drew(&mut self) {
        if let Some(number) = self.empty.take() {
            self.drawn = Some(number);
        }
    }

    /// The surface whose first frame there is to tell of, once.
    pub fn take(&mut self) -> Option<i32> {
        self.drawn.take()
    }
}

/// Records a main-thread wake before its pipe notification is sent.
pub(crate) fn mark_main_thread_wake_pending(pending: &AtomicBool) {
    pending.store(true, Ordering::Release);
}

/// Atomically updates the active state and returns whether it changed.
pub(crate) fn active_state_changed(active: &AtomicBool, next: bool) -> bool {
    active.swap(next, Ordering::Relaxed) != next
}

/// Restores a resource taken from an optional slot while an unlocked operation
/// is in progress.
pub(crate) fn restore_taken_value<T>(slot: &mut Option<T>, value: T) {
    debug_assert!(
        slot.is_none(),
        "a taken resource must be restored only once"
    );
    *slot = Some(value);
}

#[cfg(test)]
mod tests {
    use super::FirstFrame;
    // Two groups, so that rustfmt's 2021 and 2024 styles agree: Photon's own
    // tests include this file.
    use super::ActivityEvent::*;
    use super::AppChange as Change;
    use super::{Activity, ActivityEvent, ActivityQueue, Startup};

    use super::SoftwareKeyboard;
    use super::{active_state_changed, drain, mark_main_thread_wake_pending, restore_taken_value};

    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    #[test]
    fn the_keyboard_went_when_it_was_up_and_no_later_report_changes_when() {
        let start = Instant::now();
        let at = |seconds| start + std::time::Duration::from_secs(seconds);
        let mut keyboard = SoftwareKeyboard::new();
        assert!(!keyboard.reported(false, at(0)));
        assert_eq!(keyboard.gone(), None, "it never was up");
        assert!(keyboard.reported(true, at(1)));
        assert_eq!(keyboard.gone(), None);
        assert!(keyboard.reported(false, at(2)));
        assert!(!keyboard.reported(false, at(9)));
        assert_eq!(keyboard.gone(), Some(at(2)));
        keyboard.reported(true, at(10));
        assert_eq!(keyboard.gone(), None, "up again");
    }

    #[test]
    fn a_drain_ends_when_nothing_came_and_is_bounded() {
        let mut waiting = 3;
        let mut polls = 0;
        drain(|| {
            polls += 1;
            let came = waiting > 0;
            waiting -= i32::from(came);
            came
        });
        assert_eq!((waiting, polls), (0, 4));

        let mut polls = 0;
        drain(|| {
            polls += 1;
            true
        });
        assert_eq!(polls, super::DRAIN_AT_MOST);
    }

    #[test]
    fn a_first_frame_is_told_once_and_for_its_own_surface() {
        let mut frames = FirstFrame::default();
        frames.drew();
        assert_eq!(frames.take(), None, "no surface yet");
        frames.surface(1);
        assert_eq!(frames.take(), None, "nothing drawn");
        frames.drew();
        frames.drew();
        assert_eq!(frames.take(), Some(1));
        frames.drew();
        assert_eq!(frames.take(), None, "only the first");

        frames.surface(2);
        frames.drew();
        // Not told before the next surface came, which is still empty.
        frames.surface(3);
        assert_eq!(frames.take(), None);
        frames.drew();
        assert_eq!(frames.take(), Some(3));
    }

    #[test]
    fn main_thread_dispatch_marks_a_pending_wake() {
        let pending = AtomicBool::new(false);
        mark_main_thread_wake_pending(&pending);
        assert!(pending.load(Ordering::Acquire));
    }

    #[test]
    fn active_transition_is_not_lost_when_state_sync_follows() {
        let active = AtomicBool::new(false);
        assert!(active_state_changed(&active, true));
        assert!(active.load(Ordering::Acquire));
        assert!(!active_state_changed(&active, true));
        assert!(active_state_changed(&active, false));
    }

    #[test]
    fn taken_renderer_is_restored_after_the_unlocked_operation() {
        let mut slot = None;
        restore_taken_value(&mut slot, "renderer");
        assert_eq!(slot, Some("renderer"));
    }

    /// What each event of `events` changed, after those of `before`.
    fn changes(before: &[ActivityEvent], events: &[ActivityEvent]) -> Vec<Change> {
        let mut activity = Activity::default();
        for event in before {
            activity.apply(*event);
        }
        events
            .iter()
            .flat_map(|event| activity.apply(*event))
            .collect()
    }

    const LAUNCH: [ActivityEvent; 4] = [Started, Resumed, SurfaceCreated, FocusGained];

    #[test]
    fn a_launch_shows_the_app_and_activates_it_with_the_focus() {
        assert_eq!(changes(&[], &LAUNCH), [Change::Shown, Change::Activated]);
        assert_eq!(changes(&[], &LAUNCH[..3]), [Change::Shown]);
    }

    /// A dialog, the notification shade, the other half of a split screen: the
    /// input goes, the app stays on screen.
    #[test]
    fn losing_the_focus_or_a_pause_does_not_hide_the_app() {
        for (away, back) in [(FocusLost, FocusGained), (Paused, Resumed)] {
            assert_eq!(
                changes(&LAUNCH, &[away, back]),
                [Change::Deactivated, Change::Activated]
            );
        }
        assert_eq!(
            changes(&LAUNCH, &[FocusLost, Paused, Resumed]),
            [Change::Deactivated],
            "resumed, but the focus is elsewhere"
        );
    }

    /// Home and back, in the orders Android sends it in.
    #[test]
    fn a_stop_hides_the_app_once_and_a_start_shows_it() {
        for leave in [
            [Paused, FocusLost, Stopped, SurfaceLost],
            [FocusLost, Paused, SurfaceLost, Stopped],
            [Paused, Stopped, SurfaceLost, FocusLost],
        ] {
            assert_eq!(
                changes(&LAUNCH, &leave),
                [Change::Deactivated, Change::Hidden]
            );
        }
        let gone = [&LAUNCH[..], &[Paused, FocusLost, Stopped, SurfaceLost]].concat();
        assert_eq!(changes(&gone, &LAUNCH), [Change::Shown, Change::Activated]);
        // Unlocked with something over the app: on screen, no input yet.
        assert_eq!(changes(&gone, &[Started, Resumed]), [Change::Shown]);
    }

    #[test]
    fn a_surface_lost_and_made_again_changes_nothing_for_the_app() {
        assert_eq!(changes(&LAUNCH, &[SurfaceLost, SurfaceCreated]), []);
    }

    /// The glue may have started before anybody listened, but a surface is no
    /// reason to show an activity that was stopped.
    #[test]
    fn a_surface_shows_only_an_activity_never_heard_of() {
        assert_eq!(changes(&[], &[SurfaceCreated]), [Change::Shown]);
        assert_eq!(changes(&[Started, Stopped], &[SurfaceCreated]), []);
    }

    #[test]
    fn events_are_acted_on_in_the_order_they_came() {
        let mut queue = ActivityQueue::default();
        let mut activity = Activity::default();
        for event in LAUNCH.into_iter().chain([Paused, Resumed, Paused]) {
            queue.push(event);
        }
        while let Some(event) = queue.pop() {
            activity.apply(event);
        }
        assert!(queue.is_empty());
        assert!(activity.shown());
        assert!(!activity.active(), "the resume undid the later pause");
    }

    /// Any events in any order: the changes nest, and none is told twice.
    #[test]
    fn changes_nest_whatever_the_order_of_events() {
        const ALL: [ActivityEvent; 10] = [
            Started,
            Resumed,
            Paused,
            Stopped,
            FocusGained,
            FocusLost,
            SurfaceCreated,
            SurfaceLost,
            LowMemory,
            Destroyed,
        ];
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut activity = Activity::default();
        let (mut shown, mut active) = (false, false);
        for step in 0..100_000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let event = ALL[(seed % ALL.len() as u64) as usize];
            for change in activity.apply(event) {
                match change {
                    Change::Shown => assert!(!std::mem::replace(&mut shown, true)),
                    Change::Hidden => {
                        assert!(!active, "hidden while active at step {step}");
                        assert!(std::mem::replace(&mut shown, false));
                    }
                    Change::Activated => {
                        assert!(shown, "active off screen at step {step}");
                        assert!(!std::mem::replace(&mut active, true));
                    }
                    Change::Deactivated => assert!(std::mem::replace(&mut active, false)),
                    Change::LowMemory => assert_eq!(event, LowMemory),
                }
            }
            assert_eq!((shown, active), (activity.shown(), activity.active()));
        }
    }

    /// The event loop's use of [`Startup`] (`jni.rs`), without Android.
    #[derive(Default)]
    struct Loop {
        activity: Activity,
        startup: Startup,
        starts: usize,
    }

    impl Loop {
        /// One turn of the loop: every event that came, then the start.
        fn turn(&mut self, events: &[ActivityEvent]) {
            for event in events {
                match event {
                    SurfaceCreated => self.startup.surface_bound(),
                    SurfaceLost => self.startup.surface_lost(),
                    _ => {}
                }
                self.activity.apply(*event);
            }
            self.starts += usize::from(self.startup.take_start(self.activity.shown()));
        }

        fn after(turns: &[&[ActivityEvent]]) -> Loop {
            let mut this = Loop::default();
            for events in turns {
                this.turn(events);
            }
            this
        }
    }

    const HOME: [ActivityEvent; 4] = [Paused, FocusLost, Stopped, SurfaceLost];

    #[test]
    fn the_app_starts_once_on_an_ordinary_launch() {
        let mut app = Loop::after(&[&[Started, Resumed]]);
        assert_eq!(app.starts, 0, "started with no surface");
        app.turn(&[SurfaceCreated]);
        assert!(app.starts == 1 && app.startup.ready());
        app.turn(&[FocusGained]);
        app.turn(&HOME);
        assert!(!app.startup.ready(), "a frame with no surface");
        app.turn(&LAUNCH);
        assert!(app.starts == 1 && app.startup.ready());
    }

    /// Home before the first frame, in one turn of the loop or in two, or with
    /// the stop heard before the surface goes: the app starts when it is back.
    #[test]
    fn home_before_the_start_puts_it_off() {
        for leave in [
            &[&[
                Started,
                Resumed,
                SurfaceCreated,
                Paused,
                Stopped,
                SurfaceLost,
            ][..]][..],
            &[
                &[Started, Resumed, SurfaceCreated, Paused, Stopped],
                &[SurfaceLost],
            ],
            &[&[
                Started,
                Resumed,
                SurfaceCreated,
                SurfaceLost,
                Paused,
                Stopped,
            ]],
        ] {
            let mut app = Loop::after(leave);
            assert_eq!(app.starts, 0, "started off screen: {leave:?}");
            app.turn(&LAUNCH);
            assert!(app.starts == 1 && app.startup.ready(), "{leave:?}");
            app.turn(&HOME);
            app.turn(&LAUNCH);
            assert_eq!(app.starts, 1, "{leave:?}");
        }
    }

    #[test]
    fn a_first_surface_that_is_replaced_does_not_lose_the_start() {
        let mut app = Loop::after(&[&[Started, Resumed, SurfaceCreated, SurfaceLost]]);
        assert_eq!(app.starts, 0);
        app.turn(&[SurfaceCreated]);
        assert!(app.starts == 1 && app.startup.ready());
        // All of it in one turn, and with no word of the loss.
        for events in [
            &[Started, SurfaceCreated, SurfaceLost, SurfaceCreated][..],
            &[Started, SurfaceCreated, SurfaceCreated],
        ] {
            let app = Loop::after(&[events]);
            assert!(app.starts == 1 && app.startup.ready(), "{events:?}");
        }
    }

    /// The screen locks during the launch: some locks keep the surface.
    #[test]
    fn a_lock_during_the_launch_puts_the_start_off() {
        let mut app = Loop::after(&[&[Started, Resumed, SurfaceCreated, Paused, Stopped]]);
        assert!(app.startup.has_surface() && app.starts == 0);
        app.turn(&[Started]);
        assert_eq!(app.starts, 1, "back on the surface it had");
        app.turn(&[Resumed, FocusGained]);
        assert_eq!(app.starts, 1);
    }

    #[test]
    fn a_frame_asked_for_does_not_spin_the_loop_while_none_can_be_drawn() {
        let mut startup = Startup::default();
        assert!(!startup.pumps(true, true), "no surface yet");
        startup.surface_bound();
        assert!(!startup.pumps(true, true), "not started yet");
        assert!(startup.take_start(true));
        assert!(startup.pumps(true, true));
        assert!(!startup.pumps(true, false), "nobody asked");
        assert!(!startup.pumps(false, true), "off screen");
        startup.surface_lost();
        assert!(
            !startup.pumps(true, true),
            "on screen, between two surfaces"
        );
        startup.surface_bound();
        assert!(startup.pumps(true, true), "the demand is met now");
    }

    /// Any events in any order, any number to a turn, over many launches: the app
    /// has started exactly once since the first turn that ended on screen with a
    /// surface, not at all before it, and a frame can be drawn only then.
    #[test]
    fn the_app_starts_exactly_once_whatever_the_order_of_events() {
        const EVENTS: [ActivityEvent; 9] = [
            Started,
            Resumed,
            Paused,
            Stopped,
            FocusGained,
            FocusLost,
            SurfaceCreated,
            SurfaceLost,
            LowMemory,
        ];
        let mut seed = 0x5eed_0300_u64;
        let mut below = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) as usize % n
        };
        let mut put_off = 0;
        for launch in 0..5_000 {
            let mut app = Loop::default();
            let (mut surface, mut had_one, mut due) = (false, false, false);
            for _ in 0..30 {
                let events: Vec<_> = (0..below(4)).map(|_| EVENTS[below(EVENTS.len())]).collect();
                for event in &events {
                    surface = match event {
                        SurfaceCreated => true,
                        SurfaceLost => false,
                        _ => surface,
                    };
                    had_one |= surface;
                }
                app.turn(&events);
                put_off += usize::from(had_one && !due && !(app.activity.shown() && surface));
                due |= app.activity.shown() && surface;
                assert_eq!(app.starts, usize::from(due), "launch {launch}");
                assert_eq!(app.startup.ready(), due && surface, "launch {launch}");
            }
        }
        assert!(put_off > 1_000, "too tame: put off in {put_off} turns");
    }
}
