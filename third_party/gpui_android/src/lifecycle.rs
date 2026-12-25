//! Small platform-lifecycle invariants shared with host-runnable regressions,
//! and what the activity's life means for the app ([`Activity`]).
//!
//! Nothing here is Android's, and the file stands alone, so its tests run on any
//! host.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};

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
    // Two groups, so that rustfmt's 2021 and 2024 styles agree: Photon's own
    // tests include this file.
    use super::ActivityEvent::*;
    use super::AppChange as Change;
    use super::{Activity, ActivityEvent, ActivityQueue};

    use super::{active_state_changed, mark_main_thread_wake_pending, restore_taken_value};

    use std::sync::atomic::{AtomicBool, Ordering};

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
}
