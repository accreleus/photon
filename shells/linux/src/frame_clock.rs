//! The presentation cadence the playout controller adapts on, read off GTK's frame clock (#173).
//!
//! ## What this is for
//!
//! The core's playout controller descends on the standard deviation of *presentation* intervals —
//! when frames reached the glass. On macOS that series is `CAMetalDrawable.presentedTime`.
//! `gtk4paintablesink` has no equivalent callback: it publishes a `GdkPaintable` and says nothing
//! about when the compositor put it on screen. Without a series the controller holds its opening
//! target for the whole session unless something freezes, which is what #172 left the Linux client
//! doing.
//!
//! GTK does know. `GdkFrameTimings::presentation_time` is the compositor's reported presentation
//! time for a frame, and it belongs to the **widget's** frame clock rather than to the sink —
//! which is why the reading has to start here, in the shell, and be handed to the engine.
//!
//! ## Why the timings are swept rather than read
//!
//! A frame's presentation time is not known when that frame is painted; the compositor reports it
//! afterwards. So `after-paint` cannot read the frame it just painted. What it can do is walk
//! GDK's short history of previous frames and take the ones whose timings are now
//! [complete][gdk::FrameTimings::is_complete] — the flag that says no further information is
//! coming for that frame. That is what [`Presentation::sweep`] does, tracking how far it has got
//! so no frame is reported twice and none is invented.
//!
//! Reporting a frame late does not distort anything: intervals are differences between two
//! presentation timestamps, not between two moments of observation.
//!
//! ## Why `after-paint` and not a tick callback
//!
//! `gtk_widget_add_tick_callback` would be the obvious hook and it is the wrong one, because
//! installing it *keeps the frame clock running*. A clock that runs at 60 Hz whether or not video
//! is arriving reports a smooth 16.7 ms cadence straight through a video stall — the panel is
//! still refreshing, it is just showing the same frame — and the freeze rule, which is the Linux
//! client's only working signal today, would stop firing. Subscribing to `after-paint` without
//! forcing the clock leaves it idling when nothing repaints, so a stall shows up as one long
//! interval, which is what it is.
//!
//! ## What is still not exact
//!
//! The frame clock is the toplevel's, not the picture's: it measures when the *window* was
//! presented. While the video is the only thing invalidating, those are the same frames. An
//! animating widget elsewhere in the window would add paints the video did not cause, so the
//! sweep runs only while the stage actually holds a paintable — and the engine independently
//! ignores everything outside a running session.

use std::cell::Cell;
use std::rc::Rc;

use gdk4 as gdk;
use gtk::prelude::*;
use quasar_client_core::media_gstreamer;

/// How far the sweep has got through GDK's frame history.
///
/// `Cell` rather than a lock: every method here runs on the GTK main thread and nowhere else.
#[derive(Default)]
struct Presentation {
    /// The next frame counter to look at. Frames below it are reported or given up on.
    next: Cell<i64>,
}

impl Presentation {
    /// Report every frame whose timings have completed since the last sweep.
    ///
    /// Three shapes, and the middle one is the reason this is a loop rather than a read:
    ///
    /// * complete timings — report the frame and move on;
    /// * timings that exist but are not complete yet — **stop**. Frames complete in order, so
    ///   nothing after this one is ready either, and it will be picked up next time;
    /// * no timings at all — the frame fell out of GDK's history before the sweep reached it.
    ///   Skip it. The engine sees the resulting jump in counters and re-anchors rather than
    ///   differencing across the hole.
    fn sweep(&self, clock: &gdk::FrameClock) {
        self.sweep_with(
            clock.history_start(),
            clock.frame_counter(),
            |counter| {
                clock
                    .timings(counter)
                    .map(|timings| (timings.is_complete(), timings.presentation_time()))
            },
            media_gstreamer::linux::record_frame_presentation,
        );
    }

    /// The sweep itself, over an injected history.
    ///
    /// `timings` answers, for one frame counter, `(complete, presentation_time_us)` or `None` when
    /// GDK no longer holds that frame. Injected because a real `GdkFrameClock` needs a realized
    /// widget on a display, and the interesting cases — a frame that is not complete yet, a frame
    /// that aged out mid-sweep — cannot be produced on demand from a live one.
    fn sweep_with(
        &self,
        history_start: i64,
        current: i64,
        timings: impl Fn(i64) -> Option<(bool, i64)>,
        mut report: impl FnMut(i64, i64),
    ) {
        // A position behind what GDK still holds would re-report frames the sweep already took.
        let mut next = self.next.get().max(history_start);
        while next <= current {
            match timings(next) {
                Some((true, presentation_time_us)) => {
                    report(next, presentation_time_us);
                    next += 1;
                }
                Some((false, _)) => break,
                None => next += 1,
            }
        }
        self.next.set(next);
    }

    /// Start again from wherever the clock is now.
    ///
    /// A widget that was unrealized and realized again gets a different clock, and a counter from
    /// the old one is not a position in the new one's history.
    fn restart(&self) {
        self.next.set(0);
    }
}

/// Feed `stage`'s presentation cadence to the engine for as long as it is realized.
///
/// `stage` is the widget the video paintable is mounted on. The sweep runs only while it actually
/// holds one: a window painting for some other reason is not a video presentation cadence, and
/// the engine has no way to tell the difference from its side.
pub fn observe(stage: &gtk::Picture) {
    let state = Rc::new(Presentation::default());

    let started = state.clone();
    let watched = stage.clone();
    stage.connect_realize(move |widget| {
        let Some(clock) = widget.frame_clock() else {
            eprintln!(
                "photon: the video stage realized without a frame clock; the playout controller \
                 will run on the submit fallback"
            );
            return;
        };
        started.restart();
        let sweeping = started.clone();
        let stage = watched.clone();
        clock.connect_after_paint(move |clock| {
            if stage.paintable().is_some() {
                sweeping.sweep(clock);
            }
        });
    });

    let stopped = state.clone();
    stage.connect_unrealize(move |_| stopped.restart());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A history where frame `counter` has timings `(complete, presentation_time)`, and anything
    /// not listed has aged out of GDK's buffer.
    fn history(frames: &[(i64, bool, i64)]) -> impl Fn(i64) -> Option<(bool, i64)> + '_ {
        move |counter| {
            frames
                .iter()
                .find(|(frame, _, _)| *frame == counter)
                .map(|(_, complete, presentation)| (*complete, *presentation))
        }
    }

    fn swept(
        state: &Presentation,
        history_start: i64,
        current: i64,
        frames: &[(i64, bool, i64)],
    ) -> Vec<(i64, i64)> {
        let reported = RefCell::new(Vec::new());
        state.sweep_with(history_start, current, history(frames), |counter, time| {
            reported.borrow_mut().push((counter, time));
        });
        reported.into_inner()
    }

    /// The ordinary sweep: every completed frame, once, in order.
    #[test]
    fn a_sweep_reports_each_completed_frame_once() {
        let state = Presentation::default();
        let frames = [(1, true, 1_000), (2, true, 17_667), (3, true, 34_334)];
        assert_eq!(
            swept(&state, 1, 3, &frames),
            vec![(1, 1_000), (2, 17_667), (3, 34_334)]
        );
        // A second sweep with nothing new must report nothing: a frame reported twice would put a
        // zero-length interval into the controller's window.
        assert!(swept(&state, 1, 3, &frames).is_empty());
    }

    /// A frame whose timings are not complete stops the sweep — it is not skipped.
    ///
    /// Frames complete in order, so a later frame that happens to be complete is not evidence
    /// about this one. Skipping ahead would report frame 3 before frame 2 and leave frame 2 to be
    /// reported afterwards, out of order and differenced against the wrong neighbour.
    #[test]
    fn an_incomplete_frame_stops_the_sweep_and_is_picked_up_next_time() {
        let state = Presentation::default();
        let pending = [(1, true, 1_000), (2, false, 0), (3, true, 34_334)];
        assert_eq!(swept(&state, 1, 3, &pending), vec![(1, 1_000)]);

        // The compositor reports frame 2, and the next sweep resumes exactly there.
        let settled = [(1, true, 1_000), (2, true, 17_667), (3, true, 34_334)];
        assert_eq!(
            swept(&state, 1, 3, &settled),
            vec![(2, 17_667), (3, 34_334)]
        );
    }

    /// A frame that aged out of GDK's history before the sweep reached it is skipped, not waited
    /// for — otherwise the sweep would stall on it forever and the series would stop.
    ///
    /// The engine sees the jump from 1 to 3 and re-anchors rather than differencing across it.
    #[test]
    fn a_frame_that_aged_out_of_the_history_is_skipped_rather_than_waited_for() {
        let state = Presentation::default();
        let holed = [(1, true, 1_000), (3, true, 34_334)];
        assert_eq!(
            swept(&state, 1, 3, &holed),
            vec![(1, 1_000), (3, 34_334)],
            "the hole is a gap in what is reported, not the end of reporting"
        );
    }

    /// A sweep that falls far behind resumes at what GDK still holds, rather than re-reading a
    /// window that has already rolled over.
    #[test]
    fn a_sweep_that_fell_behind_resumes_at_the_oldest_frame_still_held() {
        let state = Presentation::default();
        state.next.set(2);
        let frames = [(40, true, 700_000), (41, true, 716_667)];
        assert_eq!(
            swept(&state, 40, 41, &frames),
            vec![(40, 700_000), (41, 716_667)]
        );
    }

    /// A re-realized widget gets a different clock, and a counter from the old one is not a
    /// position in the new one's history.
    #[test]
    fn a_restart_forgets_the_previous_clocks_position() {
        let state = Presentation::default();
        state.next.set(4_096);
        state.restart();
        assert_eq!(state.next.get(), 0);
    }
}
