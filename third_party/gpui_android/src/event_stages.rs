//! Pure event-loop stage helpers for the Android backend.
//!
//! The Android JNI event loop (`android::jni::run_event_loop`) is structured
//! as **poll → decode → dispatch → draw**. The stage *decisions* live here as
//! pure, platform-free functions so they are unit-testable on any host; the
//! Android-only glue in `android::jni` / `android::window` maps NDK types onto
//! them and performs the effects.
//!
//! Keeping the predicates here (rather than inline in the loop) is what makes
//! the loop's complexity testable: every branch below has a unit test.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// Frame-pump cadence used when momentum scrolling or a fling animation needs
/// continuous frames. Mirrors `android::jni::FRAME_POLL_INTERVAL`.
pub const FRAME_POLL_INTERVAL: Duration = Duration::from_millis(8);

/// Device pixels per logical pixel, shared by everything that has to turn one into
/// the other. It changes while the window is open ("Display size"), so a clone is
/// kept, never the number.
#[derive(Clone, Debug)]
pub struct Scale(Arc<AtomicU32>);

impl Scale {
    pub fn new(scale: f32) -> Self {
        Scale(Arc::new(AtomicU32::new(scale.to_bits())))
    }

    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }

    /// Sets it for every clone. Whether it changed.
    pub fn set(&self, scale: f32) -> bool {
        self.0.swap(scale.to_bits(), Ordering::Relaxed) != scale.to_bits()
    }

    /// A place in the window, in logical pixels.
    pub fn logical(&self, x: f32, y: f32) -> (f32, f32) {
        let scale = self.get();
        (x / scale, y / scale)
    }

    /// The text cursor in the window's own pixels, as Android's views count: x, top and
    /// bottom.
    pub fn cursor(&self, x: f32, y: f32, height: f32) -> (f32, f32, f32) {
        let scale = self.get();
        (x * scale, y * scale, (y + height) * scale)
    }
}

/// One-shot frame demand registered by GPUI's `schedule_frame`.
///
/// `Window::on_next_frame` (and any dirtying refresh) ends in
/// `PlatformWindow::schedule_frame`; without recording that here, the
/// event loop has no wake source for a one-shot animation and can block
/// in the poll indefinitely. The flag is one-shot, not a polling mode:
/// [`take`](Self::take) at frame delivery clears it, so the loop wakes
/// at frame cadence for a single frame unless the frame's own callback
/// schedules another (continuous animation).
#[derive(Debug, Default)]
pub struct ScheduledFrame {
    pending: std::sync::atomic::AtomicBool,
}

impl ScheduledFrame {
    /// Create an empty (no frame demanded) schedule flag.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one demanded frame (idempotent until delivered).
    pub fn schedule(&self) {
        self.pending
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether a demanded frame is still undelivered.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.pending.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Consume the demand at frame delivery; returns whether one was pending.
    pub fn take(&self) -> bool {
        self.pending
            .swap(false, std::sync::atomic::Ordering::Relaxed)
    }
}

/// Decide how long the event loop may block waiting for OS events.
///
/// * `needs_frame_pump` — momentum scroll / fling animation is active or a
///   [`ScheduledFrame`] is pending (GPUI `schedule_frame` demand, e.g. a
///   one-shot `on_next_frame` animation), so the loop must wake at frame
///   cadence instead of blocking indefinitely.
/// * `next_delayed_task` — how long until the next delayed main-thread task is
///   due, if any.
///
/// Returns `None` to block indefinitely, otherwise the wake timeout.
pub fn frame_poll_timeout(
    needs_frame_pump: bool,
    next_delayed_task: Option<Duration>,
) -> Option<Duration> {
    frame_poll_timeout_with_interval(needs_frame_pump, FRAME_POLL_INTERVAL, next_delayed_task)
}

/// [`frame_poll_timeout`] with an explicit pump cadence (thermal slowdown).
pub fn frame_poll_timeout_with_interval(
    needs_frame_pump: bool,
    pump_interval: Duration,
    next_delayed_task: Option<Duration>,
) -> Option<Duration> {
    if needs_frame_pump {
        Some(pump_interval)
    } else {
        next_delayed_task.map(whole_millis_up)
    }
}

/// `timeout` rounded up to a whole millisecond. `ALooper_pollOnce` takes whole
/// milliseconds and the glue truncates, so the last fraction before a timer
/// was polled as zero, over and over, until the timer was due.
fn whole_millis_up(timeout: Duration) -> Duration {
    Duration::from_millis(timeout.as_nanos().div_ceil(1_000_000) as u64)
}

/// How long to wait before attempt `attempts + 1` at giving a renderer its new
/// surface, after `attempts` failures: 100 ms, doubling, at most 5 s.
pub fn recovery_backoff(attempts: u32) -> Duration {
    Duration::from_millis(50u64 << attempts.clamp(1, 7)).min(Duration::from_secs(5))
}

/// Whether a frame's scene is left undrawn. An opaque window skips an empty one,
/// which would only flash. In a transparent window an empty scene is a picture of
/// its own, the surface behind and no UI over it (a video with its controls
/// hidden), and skipping it would leave the last UI on top for good.
pub fn skips_scene(empty: bool, transparent: bool) -> bool {
    empty && !transparent
}

/// `url` as a log may show it: its scheme and host. A deep link's path and
/// query name what the person opens, and may carry a token.
pub fn url_for_log(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once(':') else {
        return "(not a URL)".to_owned();
    };
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return "(not a URL)".to_owned();
    }
    let host = rest
        .strip_prefix("//")
        .and_then(|rest| rest.split(['/', '?', '#', '\\']).next())
        .and_then(|authority| authority.rsplit('@').next())
        .unwrap_or_default();
    if host.is_empty() {
        format!("{scheme}:…")
    } else {
        format!("{scheme}://{host}/…")
    }
}

/// Android `PowerManager` thermal status (0 none .. 6 shutdown),
/// reduced to the bands the frame pump reacts to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum ThermalLevel {
    /// No thermal constraint (statuses 0-1).
    #[default]
    Nominal,
    /// Moderate throttling (status 2): halve the pump cadence.
    Moderate,
    /// Severe throttling (status 3): quarter cadence.
    Severe,
    /// Critical or worse (status 4+): minimal cadence.
    Critical,
}

impl ThermalLevel {
    /// Map an Android `PowerManager.THERMAL_STATUS_*` value.
    #[must_use]
    pub fn from_android_status(status: u32) -> Self {
        match status {
            0 | 1 => Self::Nominal,
            2 => Self::Moderate,
            3 => Self::Severe,
            _ => Self::Critical,
        }
    }

    /// Frame-pump cadence under this thermal level. Momentum and
    /// scheduled frames still run, just less often, so the device can
    /// shed heat instead of being throttled harder by the OS.
    #[must_use]
    pub fn frame_interval(self) -> Duration {
        match self {
            Self::Nominal => FRAME_POLL_INTERVAL,
            Self::Moderate => Duration::from_millis(16),
            Self::Severe => Duration::from_millis(33),
            Self::Critical => Duration::from_millis(50),
        }
    }
}

/// Decide whether the loop should pump a GPUI frame this iteration.
///
/// All conditions must hold: the window is initialised (`init_done`) and the
/// app is on screen (`shown`, with or without the focus), and at least one wake source fired:
/// `force_frame` (first frame after poll), `event_woke` (an OS event arrived),
/// `main_wake` (a main-thread task was dispatched), or `needs_pump`
/// (momentum scroll / fling animation in progress, or a pending
/// [`ScheduledFrame`]).
// The flags are independent wake conditions with no natural grouping;
// bundling them would churn the platform event-loop call sites.
#[allow(clippy::fn_params_excessive_bools)]
pub fn should_pump_frame(
    init_done: bool,
    shown: bool,
    force_frame: bool,
    event_woke: bool,
    main_wake: bool,
    needs_pump: bool,
) -> bool {
    init_done && shown && (force_frame || event_woke || main_wake || needs_pump)
}

/// Motion-event kind, independent of the NDK input types.
///
/// The Android-only layer maps `android_activity::input::MotionAction` onto
/// this enum so the per-pointer decode below stays testable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionKind {
    Down,
    PointerDown,
    Up,
    PointerUp,
    Move,
    Cancel,
    Other,
}

/// Masked touch actions delivered to `AndroidWindow::handle_touch`.
/// These match the `AMOTION_EVENT_ACTION_*` constants used by the window.
pub const TOUCH_ACTION_DOWN: u32 = 0;
pub const TOUCH_ACTION_UP: u32 = 1;
pub const TOUCH_ACTION_MOVE: u32 = 2;
/// Cancellation must remain distinct from a normal release for direct contacts.
pub const TOUCH_ACTION_CANCEL: u32 = 3;

/// Lifecycle stage for one independent contact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactPhase {
    /// A new contact began.
    Down,
    /// An active contact moved.
    Move,
    /// A contact ended normally.
    Up,
    /// The platform cancelled a contact.
    Cancel,
}

/// Updates adapter-side gesture ownership and reports whether compatibility
/// mouse/scroll/pinch synthesis must be suppressed for this sample.
pub fn route_direct_contact<S: std::hash::BuildHasher>(
    claimed: &mut HashSet<i32, S>,
    id: i32,
    phase: ContactPhase,
    captured_on_down: bool,
) -> bool {
    if phase == ContactPhase::Down {
        claimed.remove(&id);
        if captured_on_down {
            claimed.insert(id);
            return true;
        }
        return false;
    }

    let was_claimed = claimed.contains(&id);
    if was_claimed && matches!(phase, ContactPhase::Up | ContactPhase::Cancel) {
        claimed.remove(&id);
    }
    was_claimed
}

/// Decode one pointer slot of a motion event.
///
/// * `Down` / `Up` / `Cancel` apply to every pointer slot.
/// * `PointerDown` / `PointerUp` apply only to the slot at `pointer_index`.
/// * `Move` applies to every slot.
/// * `Other` (hover, scroll, button, …) is skipped.
///
/// Returns the masked action to dispatch, or `None` to skip the slot.
pub fn decode_motion_slot(kind: MotionKind, pointer_index: usize, slot: usize) -> Option<u32> {
    match kind {
        MotionKind::Down => Some(TOUCH_ACTION_DOWN),
        MotionKind::Up => Some(TOUCH_ACTION_UP),
        MotionKind::Cancel => Some(TOUCH_ACTION_CANCEL),
        MotionKind::PointerDown => (slot == pointer_index).then_some(TOUCH_ACTION_DOWN),
        MotionKind::PointerUp => (slot == pointer_index).then_some(TOUCH_ACTION_UP),
        MotionKind::Move => Some(TOUCH_ACTION_MOVE),
        MotionKind::Other => None,
    }
}

/// `MotionEvent.FLAG_CANCELED`: Android 13's word, on one finger's lift, that
/// the contact was never meant (a palm, a system gesture).
pub const MOTION_FLAG_CANCELED: u32 = 0x20;

/// `action` as the contact ends: a lift Android calls cancelled is a cancel,
/// or it would tap what the palm rested on.
pub fn lifted_or_cancelled(action: u32, flags: u32) -> u32 {
    if action == TOUCH_ACTION_UP && flags & MOTION_FLAG_CANCELED != 0 {
        TOUCH_ACTION_CANCEL
    } else {
        action
    }
}

/// Key-event direction, independent of the NDK input types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyDirection {
    Press,
    Release,
}

impl KeyDirection {
    /// The `action` integer stored in `android::AndroidKeyEvent`
    /// (`ACTION_DOWN = 0`, `ACTION_UP = 1`).
    pub fn action_int(self) -> i32 {
        match self {
            KeyDirection::Press => 0,
            KeyDirection::Release => 1,
        }
    }
}

/// Decode a raw key-event action integer into a direction.
///
/// Returns `None` for anything other than down/up (e.g. `ACTION_MULTIPLE`),
/// which the loop reports as unhandled so the OS can route it elsewhere.
pub fn decode_key_action(action: i32) -> Option<KeyDirection> {
    match action {
        0 => Some(KeyDirection::Press),
        1 => Some(KeyDirection::Release),
        _ => None,
    }
}

/// Decide whether an IME cursor-anchor update must be sent to Java.
///
/// Returns `true` on the first update (`last` is `None`) or when the caret
/// origin/height changed since the last sent update. The caller records the
/// new bounds only when the JNI update succeeds, so a failed update is
/// retried on the next keystroke instead of being dropped.
pub fn ime_anchor_changed(last: Option<(f32, f32, f32)>, x: f32, y: f32, h: f32) -> bool {
    last != Some((x, y, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_recovery_is_retried_ever_more_rarely() {
        let waits: Vec<u128> = (1..=9).map(|n| recovery_backoff(n).as_millis()).collect();
        assert_eq!(waits, [100, 200, 400, 800, 1600, 3200, 5000, 5000, 5000]);
    }

    #[test]
    fn only_an_opaque_window_skips_an_empty_scene() {
        assert!(skips_scene(true, false));
        assert!(!skips_scene(true, true), "the last UI stays on the video");
        assert!(!skips_scene(false, false));
        assert!(!skips_scene(false, true));
    }

    #[test]
    fn a_logged_url_is_its_scheme_and_host() {
        for (url, shown) in [
            ("photon://launch/7f3e?server=abc", "photon://launch/…"),
            (
                "https://ann:pw@quasar.example:8443/a?token=t#f",
                "https://quasar.example:8443/…",
            ),
            ("https://quasar.example?token=t", "https://quasar.example/…"),
            ("mailto:ann@quasar.example", "mailto:…"),
            ("file:///data/secret", "file:…"),
            ("token=t", "(not a URL)"),
            ("a secret: t", "(not a URL)"),
            ("", "(not a URL)"),
        ] {
            assert_eq!(url_for_log(url), shown);
        }
    }

    /// What was handed a clone when the window opened follows a later change.
    #[test]
    fn a_scale_is_the_present_one_for_everyone_who_has_it() {
        let window = Scale::new(2.0);
        let touches = window.clone();
        assert_eq!(touches.logical(300.0, 600.0), (150.0, 300.0));
        assert!(!window.set(2.0));
        assert!(window.set(3.0));
        assert_eq!(touches.logical(300.0, 600.0), (100.0, 200.0));
        assert_eq!(touches.cursor(100.0, 200.0, 20.0), (300.0, 600.0, 660.0));
    }

    #[test]
    fn poll_blocks_without_frame_or_delayed_work() {
        assert_eq!(frame_poll_timeout(false, None), None);
        assert_eq!(
            frame_poll_timeout(false, Some(Duration::from_millis(25))),
            Some(Duration::from_millis(25))
        );
        // Frame pump wins over delayed work: momentum needs frame cadence.
        assert_eq!(
            frame_poll_timeout(true, Some(Duration::from_secs(1))),
            Some(FRAME_POLL_INTERVAL)
        );
        assert_eq!(frame_poll_timeout(true, None), Some(FRAME_POLL_INTERVAL));
        // A fraction of a millisecond waits a whole one rather than spinning;
        // a timer that is due does not wait.
        assert_eq!(
            frame_poll_timeout(false, Some(Duration::from_micros(300))),
            Some(Duration::from_millis(1))
        );
        assert_eq!(
            frame_poll_timeout(false, Some(Duration::ZERO)),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn scheduled_frame_is_a_one_shot_wake_source() {
        let scheduled = ScheduledFrame::new();
        assert!(!scheduled.is_pending());
        assert_eq!(frame_poll_timeout(scheduled.is_pending(), None), None);
        // A one-shot animation registers demand with no input, momentum,
        // or delayed task: the poll must wake at frame cadence.
        scheduled.schedule();
        scheduled.schedule();
        assert!(scheduled.is_pending());
        assert_eq!(
            frame_poll_timeout(scheduled.is_pending(), None),
            Some(FRAME_POLL_INTERVAL)
        );
        assert!(should_pump_frame(
            true,
            true,
            false,
            false,
            false,
            scheduled.is_pending()
        ));
        // Delivery consumes the demand: the loop may block again.
        assert!(scheduled.take());
        assert!(!scheduled.take());
        assert_eq!(frame_poll_timeout(scheduled.is_pending(), None), None);
        // A callback that re-schedules during its frame (continuous
        // animation) keeps exactly one frame of demand outstanding.
        scheduled.schedule();
        assert!(scheduled.take());
        scheduled.schedule();
        assert!(scheduled.is_pending());
    }

    #[test]
    fn thermal_levels_slow_the_frame_pump() {
        assert_eq!(ThermalLevel::from_android_status(0), ThermalLevel::Nominal);
        assert_eq!(ThermalLevel::from_android_status(1), ThermalLevel::Nominal);
        assert_eq!(ThermalLevel::from_android_status(2), ThermalLevel::Moderate);
        assert_eq!(ThermalLevel::from_android_status(3), ThermalLevel::Severe);
        assert_eq!(ThermalLevel::from_android_status(6), ThermalLevel::Critical);
        assert_eq!(ThermalLevel::Nominal.frame_interval(), FRAME_POLL_INTERVAL);
        assert!(ThermalLevel::Critical.frame_interval() > ThermalLevel::Severe.frame_interval());
        assert!(ThermalLevel::Severe.frame_interval() > ThermalLevel::Moderate.frame_interval());
        assert_eq!(
            frame_poll_timeout_with_interval(
                true,
                ThermalLevel::Severe.frame_interval(),
                Some(Duration::from_secs(1))
            ),
            Some(Duration::from_millis(33))
        );
    }

    #[test]
    fn frame_pump_requires_init_active_and_a_wake_source() {
        // No wake source → no frame.
        assert!(!should_pump_frame(true, true, false, false, false, false));
        // Each wake source alone suffices when initialised and active.
        assert!(should_pump_frame(true, true, true, false, false, false));
        assert!(should_pump_frame(true, true, false, true, false, false));
        assert!(should_pump_frame(true, true, false, false, true, false));
        assert!(should_pump_frame(true, true, false, false, false, true));
        // Uninitialised surface or backgrounded app → no frame.
        assert!(!should_pump_frame(false, true, true, true, true, true));
        assert!(!should_pump_frame(true, false, true, true, true, true));
    }

    #[test]
    fn motion_decode_covers_all_pointer_slots() {
        // Down/Up/Move/Cancel dispatch for every slot.
        for slot in 0..3 {
            assert_eq!(
                decode_motion_slot(MotionKind::Down, 1, slot),
                Some(TOUCH_ACTION_DOWN)
            );
            assert_eq!(
                decode_motion_slot(MotionKind::Up, 1, slot),
                Some(TOUCH_ACTION_UP)
            );
            assert_eq!(
                decode_motion_slot(MotionKind::Move, 1, slot),
                Some(TOUCH_ACTION_MOVE)
            );
            // Cancel remains distinct for direct contact cleanup.
            assert_eq!(
                decode_motion_slot(MotionKind::Cancel, 1, slot),
                Some(TOUCH_ACTION_CANCEL)
            );
        }
        // PointerDown/PointerUp dispatch only the changed pointer.
        assert_eq!(
            decode_motion_slot(MotionKind::PointerDown, 1, 1),
            Some(TOUCH_ACTION_DOWN)
        );
        assert_eq!(decode_motion_slot(MotionKind::PointerDown, 1, 0), None);
        assert_eq!(
            decode_motion_slot(MotionKind::PointerUp, 2, 2),
            Some(TOUCH_ACTION_UP)
        );
        assert_eq!(decode_motion_slot(MotionKind::PointerUp, 2, 0), None);
        // Hover/scroll/button actions are skipped.
        assert_eq!(decode_motion_slot(MotionKind::Other, 0, 0), None);
    }

    #[test]
    fn a_cancelled_lift_is_a_cancel() {
        assert_eq!(
            lifted_or_cancelled(TOUCH_ACTION_UP, 0x20),
            TOUCH_ACTION_CANCEL
        );
        assert_eq!(lifted_or_cancelled(TOUCH_ACTION_UP, 0x1), TOUCH_ACTION_UP);
        for action in [TOUCH_ACTION_DOWN, TOUCH_ACTION_MOVE, TOUCH_ACTION_CANCEL] {
            assert_eq!(lifted_or_cancelled(action, 0x20), action);
        }
    }

    #[test]
    fn key_decode_round_trips_through_action_int() {
        assert_eq!(
            decode_key_action(KeyDirection::Press.action_int()),
            Some(KeyDirection::Press)
        );
        assert_eq!(
            decode_key_action(KeyDirection::Release.action_int()),
            Some(KeyDirection::Release)
        );
        // ACTION_MULTIPLE and garbage are unhandled.
        assert_eq!(decode_key_action(2), None);
        assert_eq!(decode_key_action(-1), None);
    }

    #[test]
    fn ime_anchor_updates_only_on_change() {
        // First update always goes out.
        assert!(ime_anchor_changed(None, 10.0, 20.0, 16.0));
        // Identical caret → coalesced, no JNI.
        assert!(!ime_anchor_changed(
            Some((10.0, 20.0, 16.0)),
            10.0,
            20.0,
            16.0
        ));
        // Any component change → new update.
        assert!(ime_anchor_changed(
            Some((10.0, 20.0, 16.0)),
            11.0,
            20.0,
            16.0
        ));
        assert!(ime_anchor_changed(
            Some((10.0, 20.0, 16.0)),
            10.0,
            21.0,
            16.0
        ));
        assert!(ime_anchor_changed(
            Some((10.0, 20.0, 16.0)),
            10.0,
            20.0,
            18.0
        ));
        // Zero-size bounds are still a real (changed) position.
        assert!(ime_anchor_changed(None, 0.0, 0.0, 0.0));
        assert!(!ime_anchor_changed(Some((0.0, 0.0, 0.0)), 0.0, 0.0, 0.0));
    }

    #[test]
    fn outside_contact_keeps_compatibility_gestures() {
        let mut claims = HashSet::new();
        assert!(!route_direct_contact(
            &mut claims,
            4,
            ContactPhase::Down,
            false
        ));
        assert!(!route_direct_contact(
            &mut claims,
            4,
            ContactPhase::Move,
            false
        ));
        assert!(!route_direct_contact(
            &mut claims,
            4,
            ContactPhase::Up,
            false
        ));
        assert!(claims.is_empty());
    }

    #[test]
    fn owned_vertical_drag_and_two_contacts_suppress_synthesis_independently() {
        let mut claims = HashSet::new();
        assert!(route_direct_contact(
            &mut claims,
            1,
            ContactPhase::Down,
            true
        ));
        assert!(route_direct_contact(
            &mut claims,
            2,
            ContactPhase::Down,
            true
        ));
        assert!(route_direct_contact(
            &mut claims,
            1,
            ContactPhase::Move,
            false
        ));
        assert!(route_direct_contact(
            &mut claims,
            2,
            ContactPhase::Move,
            false
        ));
        assert!(route_direct_contact(
            &mut claims,
            1,
            ContactPhase::Up,
            false
        ));
        assert!(!route_direct_contact(
            &mut claims,
            1,
            ContactPhase::Move,
            false
        ));
        assert!(route_direct_contact(
            &mut claims,
            2,
            ContactPhase::Cancel,
            false
        ));
        assert!(claims.is_empty());
    }
}
