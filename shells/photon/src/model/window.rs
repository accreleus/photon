//! The window around the app (U11): launching in full screen, and the frame kept across runs.
//! GPUI-free; the view (`app.rs`) reads the window and applies what these rules decide.
//!
//! - [`FullscreenFollow`]: Account > Stream quality's "Launch in full screen" (on by default, kept
//!   on this Mac, as the web client's `launchImmersive` is kept on the device). A session coming
//!   on screen puts the window in native full screen; the session leaving puts it back, but only
//!   a full screen the launch entered (the web client's `leaveLaunchFullscreen`): one the person
//!   made, or left themselves during the session, is theirs.
//! - [`SavedWindow`] and [`restore`]: the frame, full screen and display, written to this Mac's
//!   preferences and put back at the next launch, clamped onto a connected display when the saved
//!   one is gone.

/// How long a full screen change may take to show in the window before it is given up on (the
/// animation takes about 0.7 s; AppKit can refuse one, e.g. with the window hidden).
pub const FULLSCREEN_PENDING_MS: u64 = 2_000;

/// How long after its session ended a launch's full screen that had not shown yet is still left
/// when it shows.
pub const LATE_LEAVE_MS: u64 = 10_000;

/// The longest a full screen toggle waits for the frame after the one that asked it
/// ([`DeferredToggle`]) before it goes to the window anyway: a hidden or covered window draws no
/// frame, and the toggle must not wait on one.
pub const DEFERRED_TOGGLE_MAX: quasar_client_core::timing::Duration =
    quasar_client_core::timing::Duration::from_millis(100);

/// A full screen toggle [`FullscreenFollow`] asked for, held until a frame has been drawn after
/// the ask (council round 2: a Play's loader is drawn windowed in the frame after the press, and
/// goes full screen from there), or until [`DEFERRED_TOGGLE_MAX`] has passed with no frame.
/// Exactly one toggle goes to the window per ask, whichever comes first.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DeferredToggle {
    /// When the toggle was asked; `None`: none waiting.
    asked: Option<quasar_client_core::timing::Instant>,
    /// A frame drawn since the ask has queued the toggle for the frame after it.
    armed: bool,
}

impl DeferredToggle {
    /// A toggle is owed to the window from `now`.
    pub fn ask(&mut self, now: quasar_client_core::timing::Instant) {
        self.asked = Some(now);
        self.armed = false;
    }

    /// A frame is being drawn: true once per ask, when it should queue the toggle for the frame
    /// after it.
    pub fn arm(&mut self) -> bool {
        if self.asked.is_some() && !self.armed {
            self.armed = true;
            return true;
        }
        false
    }

    /// The frame after the drawn one came: toggle now, if the toggle is still owed.
    pub fn next_frame(&mut self) -> bool {
        self.armed && self.asked.take().is_some()
    }

    /// No frame came (or not soon enough): toggle now, once [`DEFERRED_TOGGLE_MAX`] has passed
    /// since the ask.
    pub fn overdue(&mut self, now: quasar_client_core::timing::Instant) -> bool {
        let due = self
            .asked
            .is_some_and(|asked| now.saturating_duration_since(asked) >= DEFERRED_TOGGLE_MAX);
        if due {
            self.asked = None;
        }
        due
    }
}

/// What the launch did to the window's full screen, and what it still owes it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FullscreenFollow {
    /// A session was on screen at the last frame.
    in_session: bool,
    /// The launch put the window in full screen for this session (so its end takes it out).
    entered: bool,
    /// A change still to make once none is in flight: the full screen wanted.
    owed: Option<bool>,
    /// A change asked of the window and not yet seen: the full screen wanted, and when (ms).
    pending: Option<(bool, u64)>,
    /// The window was seen in the launch's full screen (only then can the person have left it).
    confirmed: bool,
    /// The session ended before the launch's full screen showed: leave it if it shows after all,
    /// until this time (ms).
    leave_by: Option<u64>,
}

impl FullscreenFollow {
    /// One frame: `setting` (launch in full screen), whether a session the person launched or
    /// continued is on screen (not one rejoined after a reload, #189), whether the
    /// window is in full screen now, whether the person asked to toggle it (⌃⌘F, the menu, the
    /// HUD's button), and the model clock. Returns whether the view toggles the window now. One
    /// change in flight at a time: the next waits until the window shows the last.
    pub fn follow(
        &mut self,
        setting: bool,
        in_session: bool,
        fullscreen: bool,
        manual: bool,
        now_ms: u64,
    ) -> bool {
        if let Some((want, since)) = self.pending {
            if fullscreen == want || now_ms.saturating_sub(since) >= FULLSCREEN_PENDING_MS {
                self.pending = None;
            }
        }
        if self.entered && fullscreen {
            self.confirmed = true;
        }
        let started = in_session && !self.in_session;
        let ended = !in_session && self.in_session;
        self.in_session = in_session;
        if self.leave_by.is_some_and(|by| now_ms > by) || started {
            self.leave_by = None;
        }
        // Where the window is headed: the change in flight, else where it is.
        let heading = self.owed.or(self.pending.map(|(want, _)| want));
        let heading = heading.unwrap_or(fullscreen);
        if manual {
            // The person's choice: the session's end leaves it alone.
            self.entered = false;
            self.confirmed = false;
            self.leave_by = None;
            self.owed = Some(!heading);
        } else {
            // The person left the launch's full screen (the green button): theirs from now. Only
            // once the window was seen in it: a change that timed out keeps `entered`, so the
            // session's end still leaves a full screen that lands late.
            let settled = self.pending.is_none() && self.owed.is_none();
            if self.entered && self.confirmed && settled && !fullscreen {
                self.entered = false;
                self.confirmed = false;
            }
            if started && setting && !heading {
                self.entered = true;
                self.confirmed = false;
                self.owed = Some(true);
            }
            if ended && self.entered {
                if self.confirmed || fullscreen {
                    self.owed = Some(false);
                } else {
                    self.leave_by = Some(now_ms + LATE_LEAVE_MS);
                }
                self.entered = false;
                self.confirmed = false;
            }
            // The launch's full screen landed after its session ended: leave it.
            let landed = !in_session && fullscreen && self.pending.is_none();
            if landed && self.owed.is_none() && self.leave_by.take().is_some() {
                self.owed = Some(false);
            }
        }
        if self.pending.is_some() {
            return false;
        }
        match self.owed.take() {
            Some(want) if want != fullscreen => {
                self.pending = Some((want, now_ms));
                true
            }
            _ => false,
        }
    }

    /// Where the window's full screen is headed when it is `fullscreen` now: the change owed or
    /// in flight, else where it is. A transition AppKit is still animating reports the old state;
    /// a decision made on that (Couch mode's entering) would undo itself when it lands.
    pub fn heading(&self, fullscreen: bool, now_ms: u64) -> bool {
        let pending = self
            .pending
            .filter(|(_, since)| now_ms.saturating_sub(*since) < FULLSCREEN_PENDING_MS)
            .map(|(want, _)| want);
        self.owed.or(pending).unwrap_or(fullscreen)
    }

    /// AppKit reported the window's full screen changed (whatever asked for it, the person's
    /// green button included): the change in flight is over, and where the window is now is
    /// where it is headed. Without this a person's exit inside [`FULLSCREEN_PENDING_MS`] left
    /// the old request standing, and Couch mode read the window as still headed for full screen.
    pub fn window_changed(&mut self) {
        self.pending = None;
    }

    /// The launch's full screen is on the window (its end will leave it).
    pub fn entered(&self) -> bool {
        self.entered
    }

    /// A full screen change is asked of the window or still owed to it: its frame is in motion.
    pub fn changing(&self) -> bool {
        self.pending.is_some() || self.owed.is_some()
    }
}

/// A display as the restore rule needs it: its id (the display's UUID, stable across launches
/// and reconnections) and its visible frame (`NSScreen.visibleFrame`: without the menu bar and
/// the Dock) in points from the display's top-left. A window kept inside it never has its title
/// bar under the menu bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayArea {
    pub uuid: u128,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// The window as kept between runs: its frame in points from the top-left of its display, whether
/// it was in full screen, and which display. The frame is the windowed one, also while in full
/// screen (what leaving full screen goes back to).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SavedWindow {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub fullscreen: bool,
    pub display: Option<u128>,
}

impl SavedWindow {
    /// `window=x,y,width,height` then `window_fullscreen=` and `window_display=` lines.
    pub fn encode(&self) -> String {
        let mut out = format!(
            "window={},{},{},{}\nwindow_fullscreen={}\n",
            self.x.round(),
            self.y.round(),
            self.width.round(),
            self.height.round(),
            self.fullscreen
        );
        if let Some(display) = self.display {
            out.push_str(&format!("window_display={display:032x}\n"));
        }
        out
    }

    /// The frame in a `window=` value; `None` unless four finite numbers with a positive size.
    pub fn decode_frame(value: &str) -> Option<SavedWindow> {
        let numbers: Vec<f32> = value
            .split(',')
            .map(|part| part.trim().parse::<f32>().ok().filter(|n| n.is_finite()))
            .collect::<Option<_>>()?;
        let [x, y, width, height] = numbers[..] else {
            return None;
        };
        (width > 0.0 && height > 0.0).then_some(SavedWindow {
            x,
            y,
            width,
            height,
            fullscreen: false,
            display: None,
        })
    }

    /// A `window_display=` value.
    pub fn decode_display(value: &str) -> Option<u128> {
        u128::from_str_radix(value.trim(), 16).ok()
    }
}

/// Where the window opens: on which display (by UUID; `None`: the system's choice), its frame
/// from that display's top-left, and whether it goes into full screen once shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub display: Option<u128>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub fullscreen: bool,
}

/// The window's placement at launch: the saved one on its display when that display is connected,
/// else on the first display (the main one), clamped so the whole window is on it and no smaller
/// than `min`; with nothing saved, `default` on the main display.
pub fn restore(
    saved: Option<SavedWindow>,
    displays: &[DisplayArea],
    default: (f32, f32, f32, f32),
    min: (f32, f32),
) -> Placement {
    let Some(saved) = saved else {
        let (x, y, width, height) = default;
        return Placement {
            display: None,
            x,
            y,
            width,
            height,
            fullscreen: false,
        };
    };
    let display = saved
        .display
        .and_then(|uuid| displays.iter().find(|d| d.uuid == uuid))
        .or_else(|| displays.first());
    let Some(display) = display else {
        // No display known (nothing to clamp to): the saved frame as it was.
        return Placement {
            display: None,
            x: saved.x,
            y: saved.y,
            width: saved.width.max(min.0),
            height: saved.height.max(min.1),
            fullscreen: saved.fullscreen,
        };
    };
    let width = saved.width.max(min.0).min(display.width.max(min.0));
    let height = saved.height.max(min.1).min(display.height.max(min.1));
    let x = saved
        .x
        .clamp(display.x, display.x + (display.width - width).max(0.0));
    let y = saved
        .y
        .clamp(display.y, display.y + (display.height - height).max(0.0));
    Placement {
        display: Some(display.uuid),
        x,
        y,
        width,
        height,
        fullscreen: saved.fullscreen,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deferred_toggle_goes_once_after_a_drawn_frame_or_at_its_deadline() {
        let t0 = quasar_client_core::timing::Instant::now();
        // The frame that asked is drawn, then the next frame comes: one toggle, then none.
        let mut toggle = DeferredToggle::default();
        toggle.ask(t0);
        assert!(
            !toggle.next_frame(),
            "not before a frame was drawn after the ask"
        );
        assert!(toggle.arm());
        assert!(!toggle.arm(), "armed once");
        assert!(toggle.next_frame());
        assert!(!toggle.next_frame());
        assert!(!toggle.overdue(t0 + DEFERRED_TOGGLE_MAX), "already sent");

        // No next frame ever comes (a hidden or covered window): the deadline sends it, once.
        let mut toggle = DeferredToggle::default();
        toggle.ask(t0);
        assert!(toggle.arm());
        assert!(!toggle.overdue(t0 + DEFERRED_TOGGLE_MAX / 2));
        assert!(toggle.overdue(t0 + DEFERRED_TOGGLE_MAX));
        assert!(!toggle.next_frame(), "the late frame sends nothing more");
        assert!(!toggle.overdue(t0 + DEFERRED_TOGGLE_MAX * 3));

        // Not even the asking frame is drawn (asked from a publish, the window hidden).
        let mut toggle = DeferredToggle::default();
        toggle.ask(t0);
        assert!(toggle.overdue(t0 + DEFERRED_TOGGLE_MAX));
        assert!(!toggle.arm());
    }

    /// Frames of one session under the setting: (in_session, fullscreen, manual) per frame;
    /// the frames where the view toggles.
    fn run(setting: bool, frames: &[(bool, bool, bool)]) -> Vec<usize> {
        let mut follow = FullscreenFollow::default();
        frames
            .iter()
            .enumerate()
            .filter_map(|(i, &(session, fullscreen, manual))| {
                follow
                    .follow(setting, session, fullscreen, manual, i as u64 * 16)
                    .then_some(i)
            })
            .collect()
    }

    #[test]
    fn a_session_enters_full_screen_and_its_end_leaves_it() {
        let toggles = run(
            true,
            &[
                (false, false, false),
                (true, false, false), // Play: enter
                (true, false, false), // the animation: nothing more
                (true, true, false),
                (true, true, false),
                (false, true, false), // the session left: leave
                (false, true, false),
                (false, false, false),
            ],
        );
        assert_eq!(toggles, [1, 5]);
    }

    #[test]
    fn the_setting_off_leaves_the_window_alone() {
        let toggles = run(
            false,
            &[
                (false, false, false),
                (true, false, false),
                (false, false, false),
            ],
        );
        assert!(toggles.is_empty());
    }

    #[test]
    fn a_full_screen_the_person_made_is_theirs() {
        // Already in full screen at Play: nothing to enter, and nothing to leave after.
        let toggles = run(
            true,
            &[
                (false, true, false),
                (true, true, false),
                (false, true, false),
            ],
        );
        assert!(toggles.is_empty());
        // Left with the green button during the session: the end does not toggle it back.
        let toggles = run(
            true,
            &[
                (false, false, false),
                (true, false, false),
                (true, true, false),
                (true, false, false), // the person left
                (false, false, false),
            ],
        );
        assert_eq!(toggles, [1]);
        // ⌃⌘F during the session: the person's toggle, and the end leaves the window as it is.
        let toggles = run(
            true,
            &[
                (false, false, false),
                (true, false, false),
                (true, true, false),
                (true, true, true), // ⌃⌘F: leave
                (true, false, false),
                (true, false, true), // ⌃⌘F: enter again
                (true, true, false),
                (false, true, false), // the end: theirs, stays
            ],
        );
        assert_eq!(toggles, [1, 3, 5]);
    }

    #[test]
    fn a_session_that_ends_mid_animation_still_leaves_once_it_lands() {
        let toggles = run(
            true,
            &[
                (true, false, false),  // enter
                (false, false, false), // cancelled before the window shows it
                (false, false, false),
                (false, true, false), // landed: now leave
                (false, true, false),
                (false, false, false),
            ],
        );
        assert_eq!(toggles, [0, 3]);
    }

    #[test]
    fn a_refused_change_is_given_up_after_its_time() {
        let mut follow = FullscreenFollow::default();
        assert!(follow.follow(true, true, false, false, 0));
        assert!(!follow.follow(true, true, false, false, 100));
        // Not shown in time: the wait is given up, the launch still owns full screen.
        assert!(!follow.follow(true, true, false, false, FULLSCREEN_PENDING_MS));
        assert!(follow.entered());
        // A ⌃⌘F after that is taken at once.
        assert!(follow.follow(true, true, false, true, FULLSCREEN_PENDING_MS + 16));
        assert!(!follow.entered());
    }

    #[test]
    fn a_full_screen_that_lands_after_the_timeout_still_leaves_at_the_end() {
        let mut follow = FullscreenFollow::default();
        let t = FULLSCREEN_PENDING_MS;
        assert!(follow.follow(true, true, false, false, 0));
        assert!(!follow.follow(true, true, false, false, t));
        assert!(follow.entered(), "kept across the timeout");
        // It lands late, in the session: still the launch's.
        assert!(!follow.follow(true, true, true, false, t + 500));
        // The end leaves it.
        assert!(follow.follow(true, false, true, false, t + 1_000));
        // The session ends before it ever lands, and it lands afterwards: left then.
        let mut follow = FullscreenFollow::default();
        assert!(follow.follow(true, true, false, false, 0));
        assert!(!follow.follow(true, true, false, false, t));
        assert!(!follow.follow(true, false, false, false, t + 100));
        assert!(follow.follow(true, false, true, false, t + 900));
    }

    #[test]
    fn the_saved_window_round_trips() {
        let saved = SavedWindow {
            x: 140.0,
            y: 96.0,
            width: 1280.0,
            height: 800.0,
            fullscreen: true,
            display: Some(0x0123_4567_89ab_cdef_0011_2233_4455_6677),
        };
        let text = saved.encode();
        let mut back = None;
        for line in text.lines() {
            match line.split_once('=') {
                Some(("window", value)) => back = SavedWindow::decode_frame(value),
                Some(("window_fullscreen", value)) => {
                    back.as_mut().unwrap().fullscreen = value == "true";
                }
                Some(("window_display", value)) => {
                    back.as_mut().unwrap().display = SavedWindow::decode_display(value);
                }
                _ => {}
            }
        }
        assert_eq!(back, Some(saved));
        assert_eq!(SavedWindow::decode_frame("1,2,3"), None);
        assert_eq!(SavedWindow::decode_frame("1,2,0,4"), None);
        assert_eq!(SavedWindow::decode_frame("1,2,NaN,4"), None);
    }

    /// A 1512 x 982 display: the menu bar's 33 pt at the top, the Dock's 70 pt at the bottom.
    const MAIN: DisplayArea = DisplayArea {
        uuid: 1,
        x: 0.0,
        y: 33.0,
        width: 1512.0,
        height: 879.0,
    };
    const SIDE: DisplayArea = DisplayArea {
        uuid: 2,
        x: 0.0,
        y: 25.0,
        width: 2560.0,
        height: 1415.0,
    };
    const DEFAULT: (f32, f32, f32, f32) = (120.0, 120.0, 1120.0, 700.0);
    const MIN: (f32, f32) = (720.0, 480.0);

    fn saved(x: f32, y: f32, w: f32, h: f32, display: Option<u128>) -> SavedWindow {
        SavedWindow {
            x,
            y,
            width: w,
            height: h,
            fullscreen: false,
            display,
        }
    }

    #[test]
    fn restore_puts_the_window_back_on_its_display() {
        let placed = restore(
            Some(saved(300.0, 200.0, 1600.0, 900.0, Some(2))),
            &[MAIN, SIDE],
            DEFAULT,
            MIN,
        );
        assert_eq!(
            (
                placed.display,
                placed.x,
                placed.y,
                placed.width,
                placed.height
            ),
            (Some(2), 300.0, 200.0, 1600.0, 900.0)
        );
        // Nothing saved: the default, the system's display.
        let placed = restore(None, &[MAIN, SIDE], DEFAULT, MIN);
        assert_eq!(
            (placed.display, placed.x, placed.width, placed.fullscreen),
            (None, 120.0, 1120.0, false)
        );
    }

    #[test]
    fn restore_clamps_onto_a_connected_display_when_the_saved_one_is_gone() {
        // Saved on the big side display, which is unplugged: on the main one, inside it.
        let placed = restore(
            Some(saved(1800.0, 900.0, 2000.0, 1200.0, Some(2))),
            &[MAIN],
            DEFAULT,
            MIN,
        );
        assert_eq!(placed.display, Some(1));
        assert_eq!((placed.width, placed.height), (1512.0, 879.0));
        assert_eq!((placed.x, placed.y), (0.0, 33.0));
        // Partly off its own display: pulled back on, size kept.
        let placed = restore(
            Some(saved(-50.0, 900.0, 800.0, 600.0, Some(1))),
            &[MAIN],
            DEFAULT,
            MIN,
        );
        assert_eq!((placed.x, placed.y), (0.0, 312.0));
        // As tall as the display, from its top: the title bar below the menu bar, the bottom
        // above the Dock.
        let placed = restore(
            Some(saved(100.0, 0.0, 1000.0, 982.0, Some(1))),
            &[MAIN],
            DEFAULT,
            MIN,
        );
        assert_eq!((placed.y, placed.height), (33.0, 879.0));
        assert!(placed.y + placed.height <= MAIN.y + MAIN.height);
        // Never below the window's minimum.
        let placed = restore(
            Some(saved(10.0, 10.0, 100.0, 50.0, None)),
            &[MAIN],
            DEFAULT,
            MIN,
        );
        assert_eq!((placed.width, placed.height), MIN);
        // Full screen is kept.
        let mut fs = saved(10.0, 10.0, 800.0, 600.0, Some(1));
        fs.fullscreen = true;
        assert!(restore(Some(fs), &[MAIN], DEFAULT, MIN).fullscreen);
    }
}
