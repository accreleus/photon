//! The session view: the video stage, the phase overlay, and input capture.
//!
//! ## Video
//!
//! The stage is a `GtkPicture`. Its paintable is whatever `gtk4paintablesink` publishes: the
//! engine hands the shell its video sink through `media_gstreamer::linux`'s observer, and
//! [`crate::engine::paintable_of`] reads the `paintable` property off it on the GTK main thread —
//! the sink crosses the thread because it is `Send`, the paintable does not because it is not.
//! The shell never sees a frame: a `GdkPaintable` is an opaque handle to "whatever the sink is
//! drawing".
//!
//! What the shell does read is *when* the compositor put a frame on screen: the stage's frame
//! clock carries `GdkFrameTimings::presentation_time`, which is the series the core's playout
//! controller adapts on, and it belongs to this widget rather than to the sink. See
//! [`crate::frame_clock`].
//!
//! ## Input
//!
//! Keyboard and mouse are captured here and written **straight** to the policy's input sink,
//! never through the intent channel. Input is the one path that must not queue behind anything,
//! and the sink exists precisely so it does not wait on the policy lock.
//!
//! ### Relative mouse: what this shell can and cannot do
//!
//! **GTK4 exposes no pointer lock.** GTK 4 removed explicit pointer grabs, and it does not
//! surface Wayland's `zwp_pointer_constraints_v1` / `zwp_relative_pointer_v1` — the two
//! protocols a locked, unbounded relative pointer actually needs. There is therefore no way, in
//! this toolkit version, to confine the cursor and read raw deltas.
//!
//! So this shell sends **absolute, normalized** motion (`input.md`'s `ma`), which is correct and
//! complete for a pointer that is not locked, and it does **not** fake relative motion by
//! warping the cursor back to the centre after every sample. Warp-and-recentre produces phantom
//! deltas whenever the compositor coalesces or reorders motion, fights the compositor's own
//! cursor animation, and behaves differently on every compositor — it would make the client feel
//! subtly broken in a way that is very hard to attribute later. The honest position is: absolute
//! motion works now; a locked relative pointer needs direct Wayland protocol access (a
//! `gdk_wayland_surface_get_wl_surface` path, or a compositor portal), and that is a ticket of
//! its own. See `shells/linux/README.md`.
//!
//! What *is* done is `gdk_toplevel_inhibit_system_shortcuts`, so the compositor stops eating the
//! key combinations the streamed app needs.
//!
//! ### Capture
//!
//! Whether keyboard and mouse go to the host is the policy's decision (P06-040), not this page's.
//! The page reports events and the policy's gate follows: it engages when playback starts and
//! when the video is clicked while released, releases on Ctrl+Alt+Shift+Z and on focus loss.
//! There is no pointer lock (see above), so it engages without one; Escape reaches the game.

use gdk4 as gdk;
use gtk::prelude::*;
use quasar_client_core::input::InputEvent;
use quasar_client_core::input_capture::{CaptureEvent, CaptureState};
use quasar_client_core::player::{ActiveSession, PlaybackPhase};

use crate::app::Intent;
use crate::input::{
    absolute_motion_contained, button_from_gtk, evdev_from_gdk_keycode, scroll_units_from_gtk,
    SharedInput,
};

use super::library::phase_title;
use super::{body, heading, View};

pub struct SessionPage {
    pub root: gtk::Widget,
    stage: gtk::Picture,
    overlay_box: gtk::Box,
    overlay_title: gtk::Label,
    overlay_detail: gtk::Label,
    overlay_actions: gtk::Box,
    intents: async_channel::Sender<Intent>,
    /// The phase the overlay's buttons were last built for, so they are not rebuilt on every
    /// heartbeat.
    rendered_phase: std::cell::RefCell<Option<PlaybackPhase>>,
    /// The policy's input and capture paths. Kept so playback start can engage capture.
    input: SharedInput,
}

/// This shell's engage: GTK4 has no pointer lock, and Escape belongs to the game.
const ENGAGE: CaptureEvent = CaptureEvent::Engage {
    pointer_lock: false,
    keyboard_lock: true,
};

impl SessionPage {
    pub fn new(intents: async_channel::Sender<Intent>, input: SharedInput) -> Self {
        let stage = gtk::Picture::new();
        stage.set_content_fit(gtk::ContentFit::Contain);
        stage.set_hexpand(true);
        stage.set_vexpand(true);
        // The presentation cadence the playout controller adapts on (#173). It has to be taken
        // here because the frame clock belongs to this widget, not to the sink.
        crate::frame_clock::observe(&stage);

        let well = gtk::Box::new(gtk::Orientation::Vertical, 0);
        well.add_css_class("photon-stage");
        well.set_hexpand(true);
        well.set_vexpand(true);
        well.append(&stage);

        let overlay_title = heading("", "photon-overlay-title");
        overlay_title.set_halign(gtk::Align::Center);
        let overlay_detail = body("");
        overlay_detail.set_halign(gtk::Align::Center);
        overlay_detail.set_justify(gtk::Justification::Center);
        let overlay_actions = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        overlay_actions.set_halign(gtk::Align::Center);

        let overlay_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
        overlay_box.add_css_class("photon-overlay");
        overlay_box.set_halign(gtk::Align::Center);
        overlay_box.set_valign(gtk::Align::Center);
        overlay_box.append(&overlay_title);
        overlay_box.append(&overlay_detail);
        overlay_box.append(&overlay_actions);

        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&well));
        overlay.add_overlay(&overlay_box);

        // The page itself takes focus: key events go to the focused widget's controller chain,
        // and the whole point of this screen is that it holds the keyboard.
        overlay.set_focusable(true);
        overlay.set_can_focus(true);

        let page = SessionPage {
            root: overlay.clone().upcast(),
            stage,
            overlay_box,
            overlay_title,
            overlay_detail,
            overlay_actions,
            intents,
            rendered_phase: std::cell::RefCell::new(None),
            input: input.clone(),
        };
        page.wire_input(&overlay, input);
        page
    }

    /// Mount the paintable the engine published. Called on the GTK main thread only.
    pub fn set_paintable(&self, paintable: &gdk::Paintable) {
        self.stage.set_paintable(Some(paintable));
    }

    /// Drop the paintable when the session ends, so the last frame of a finished session is not
    /// left on screen behind the next one's overlay.
    pub fn clear_paintable(&self) {
        self.stage.set_paintable(gdk::Paintable::NONE);
    }

    /// The stage's current extent in device pixels, for the engine's presentation surface.
    pub fn extent(&self) -> (u32, u32) {
        let scale = self.stage.scale_factor().max(1);
        let width = self.stage.width().max(1) * scale;
        let height = self.stage.height().max(1) * scale;
        (
            u32::try_from(width).unwrap_or(1),
            u32::try_from(height).unwrap_or(1),
        )
    }

    /// Take the keyboard. Called when this screen becomes current.
    pub fn focus(&self) {
        self.root.grab_focus();
    }

    fn wire_input(&self, root: &gtk::Overlay, input: SharedInput) {
        // --- keyboard -----------------------------------------------------------------------
        let keys = gtk::EventControllerKey::new();
        // Capture, so the streamed app sees a key before any GTK widget claims it as a mnemonic
        // or a focus move.
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);

        let intents = self.intents.clone();
        let key_input = input.clone();
        let key_stage = self.stage.clone();
        keys.connect_key_pressed(move |_, keyval, keycode, state| {
            if is_release_chord(keyval, state) {
                key_input.capture(CaptureEvent::DeliberateRelease);
                sync_cursor(&key_stage, &key_input);
                return glib::Propagation::Stop;
            }
            if let Some(reserved) = reserved_action(keyval, state) {
                let _ = intents.try_send(reserved);
                return glib::Propagation::Stop;
            }
            send_key(&key_input, keycode, true);
            glib::Propagation::Stop
        });

        let key_input = input.clone();
        keys.connect_key_released(move |_, keyval, keycode, state| {
            if is_release_chord(keyval, state) || reserved_action(keyval, state).is_some() {
                return;
            }
            send_key(&key_input, keycode, false);
        });
        root.add_controller(keys);

        // --- focus --------------------------------------------------------------------------
        //
        // Losing focus releases capture and everything the host still believes is held — but the
        // *release* is policy's, because only policy knows what actually went out on the wire.
        // This just reports the event: the capture path closes the gate and releases at once,
        // without the policy lock; the intent remains for its status line and is a no-op release
        // by the time it runs.
        let focus = gtk::EventControllerFocus::new();
        let intents = self.intents.clone();
        let focus_input = input.clone();
        let focus_stage = self.stage.clone();
        focus.connect_leave(move |_| {
            focus_input.capture(CaptureEvent::FocusLost);
            sync_cursor(&focus_stage, &focus_input);
            let _ = intents.try_send(Intent::FocusLost);
        });
        root.add_controller(focus);

        // --- pointer motion -----------------------------------------------------------------
        let motion = gtk::EventControllerMotion::new();
        let motion_input = input.clone();
        let stage = self.stage.clone();
        motion.connect_motion(move |_, x, y| {
            // Absolute and normalized over the **video**, not over the widget. The stage uses
            // `ContentFit::Contain`, so unless the window happens to match the stream's aspect
            // ratio the picture is letterboxed and the two are different rectangles. See this
            // module's docs for why there is no relative mode: GTK4 cannot lock the pointer, and
            // faking it with warp-and-recentre is worse than not offering it.
            let aspect = stage
                .paintable()
                .map(|paintable| paintable.intrinsic_aspect_ratio())
                .filter(|ratio| *ratio > 0.0);
            if let Some(event) = absolute_motion_contained(
                x,
                y,
                f64::from(stage.width()),
                f64::from(stage.height()),
                aspect,
            ) {
                motion_input.send(&event);
            }
        });
        root.add_controller(motion);

        // --- buttons ------------------------------------------------------------------------
        let click = gtk::GestureClick::new();
        // 0 = every button, including the thumb buttons every browser maps to back/forward.
        click.set_button(0);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        // A click on the video while released recaptures (#214) and is not itself forwarded: its
        // press is swallowed here and its release below, so the host never sees half a click.
        // The swallowed button is remembered by number and cleared when the gesture stops or is
        // cancelled, so a release that never arrives cannot swallow some later, unrelated one.
        let swallowed: std::rc::Rc<std::cell::Cell<Option<u32>>> = Default::default();
        let press_input = input.clone();
        let press_swallowed = swallowed.clone();
        let press_stage = self.stage.clone();
        click.connect_pressed(move |gesture, _, _, _| {
            if press_input.capture_state() == CaptureState::Released {
                let engaged = press_input
                    .capture(ENGAGE)
                    .is_some_and(|outcome| outcome.state != CaptureState::Released);
                press_swallowed.set(engaged.then(|| gesture.current_button()));
                sync_cursor(&press_stage, &press_input);
                return;
            }
            if let Some(button) = button_from_gtk(gesture.current_button()) {
                press_input.send(&InputEvent::MouseButton {
                    button,
                    pressed: true,
                });
            }
        });
        let release_input = input.clone();
        let release_swallowed = swallowed.clone();
        click.connect_released(move |gesture, _, _, _| {
            if release_swallowed.get() == Some(gesture.current_button()) {
                release_swallowed.set(None);
                return;
            }
            if let Some(button) = button_from_gtk(gesture.current_button()) {
                release_input.send(&InputEvent::MouseButton {
                    button,
                    pressed: false,
                });
            }
        });
        let stopped_swallowed = swallowed.clone();
        click.connect_stopped(move |_| stopped_swallowed.set(None));
        click.connect_cancel(move |_, _| swallowed.set(None));
        root.add_controller(click);

        // --- scroll -------------------------------------------------------------------------
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        let scroll_input = input;
        scroll.connect_scroll(move |_, dx, dy| {
            scroll_input.send(&InputEvent::Scroll {
                dx: scroll_units_from_gtk(dx),
                dy: scroll_units_from_gtk(dy),
            });
            glib::Propagation::Stop
        });
        root.add_controller(scroll);
    }

    pub fn render(&self, view: &View<'_>) {
        let Some(session) = view.state.session.as_ref() else {
            self.overlay_box.set_visible(false);
            return;
        };

        // Playing is the only phase with nothing to say. Everything else — launching,
        // recovering, ended — gets the overlay, over the last frame rather than instead of it: a
        // 300 ms reconnect that blanks the screen reads as a disconnection.
        let playing = session.phase == PlaybackPhase::Playing;
        self.overlay_box.set_visible(!playing);

        self.overlay_title.set_text(phase_title(session.phase));
        self.overlay_detail.set_text(&detail_for(session, view));

        if *self.rendered_phase.borrow() != Some(session.phase) {
            *self.rendered_phase.borrow_mut() = Some(session.phase);
            // Auto-capture when playback starts, like the macOS shell. Leaving playback needs no
            // report: the policy closes its gate itself once the stream stops.
            if playing {
                self.input.capture(ENGAGE);
            }
            self.rebuild_actions(session.phase);
        }
        // After any auto-engage above, so the first playing frame already hides the pointer.
        sync_cursor(&self.stage, &self.input);
    }

    fn rebuild_actions(&self, phase: PlaybackPhase) {
        while let Some(child) = self.overlay_actions.first_child() {
            self.overlay_actions.remove(&child);
        }
        let (label, intent, primary) = match phase {
            // A launch that has not connected yet can still be abandoned; policy tears down
            // anything the server already created rather than leaving an orphan session.
            PlaybackPhase::Launching
            | PlaybackPhase::Queued
            | PlaybackPhase::Assigned
            | PlaybackPhase::Starting
            | PlaybackPhase::Connecting
            | PlaybackPhase::Signaling
            | PlaybackPhase::WaitingForFirstFrame => ("Cancel", Intent::CancelLaunch, false),
            PlaybackPhase::Reconnecting
            | PlaybackPhase::Reattaching
            | PlaybackPhase::Failover
            | PlaybackPhase::Swapping
            | PlaybackPhase::HostLost => ("End session", Intent::StopSession, false),
            PlaybackPhase::Stopping => return,
            PlaybackPhase::Stopped
            | PlaybackPhase::Failed
            | PlaybackPhase::Rejected
            | PlaybackPhase::TakenOver => ("Back to library", Intent::LeaveSession, true),
            PlaybackPhase::Playing => return,
        };

        let button = gtk::Button::with_label(label);
        button.add_css_class(if primary {
            "photon-primary"
        } else {
            "photon-quiet"
        });
        let intents = self.intents.clone();
        button.connect_clicked(move |_| {
            let _ = intents.try_send(intent.clone());
        });
        self.overlay_actions.append(&button);
    }
}

/// The line under the phase title: the server's own words when it gave any, then the policy's
/// problem, then a fallback that says what is happening rather than nothing.
fn detail_for(session: &ActiveSession, view: &View<'_>) -> String {
    if let Some(problem) = view.state.problem.as_ref() {
        // When the core named the rung that failed, say it. "It timed out" and "signaling never
        // completed" send the player to different places (#112).
        return match problem.launch_failure.as_ref() {
            Some(failure) => format!("{} ({})", problem.message, failure.detail),
            None => problem.message.clone(),
        };
    }
    if let Some(detail) = session.state_detail.as_ref() {
        return detail.clone();
    }
    match session.phase {
        PlaybackPhase::Reconnecting | PlaybackPhase::Reattaching => format!(
            "Attempt {} — the session is still running on the host.",
            session.reconnect_attempt.saturating_add(1)
        ),
        PlaybackPhase::Queued => "Waiting for a host with capacity.".to_owned(),
        PlaybackPhase::Signaling => "Agreeing the video and audio format with the host.".to_owned(),
        PlaybackPhase::WaitingForFirstFrame => {
            "Connected. Waiting for the first frame to decode.".to_owned()
        }
        PlaybackPhase::Rejected => {
            "Nothing went wrong — the server declined this launch.".to_owned()
        }
        PlaybackPhase::TakenOver => "Another device took over this session.".to_owned(),
        _ => String::new(),
    }
}

/// The two key combinations this shell keeps for itself.
///
/// Everything else — including Escape, the Super key and the function row — goes to the streamed
/// app, which is the whole point of holding the keyboard. These two are deliberately obscure
/// enough that no game binds them, because a player whose keyboard is captured needs a way back
/// out that does not depend on the stream being healthy.
fn reserved_action(keyval: gdk::Key, state: gdk::ModifierType) -> Option<Intent> {
    if keyval == gdk::Key::F11 {
        return Some(Intent::ToggleFullscreen);
    }
    let rescue = gdk::ModifierType::CONTROL_MASK
        | gdk::ModifierType::ALT_MASK
        | gdk::ModifierType::SHIFT_MASK;
    if state.contains(rescue) && (keyval == gdk::Key::q || keyval == gdk::Key::Q) {
        return Some(Intent::StopSession);
    }
    None
}

/// Hide the pointer over the stage only while the policy has input captured; a released player
/// needs to see where they are clicking. Called after every capture report and on each render.
fn sync_cursor(stage: &gtk::Picture, input: &SharedInput) {
    let captured = input.capture_state() != CaptureState::Released;
    stage.set_cursor_from_name(if captured { Some("none") } else { None });
}

/// Ctrl+Alt+Shift+Z: the deliberate capture release (P06-040), matching the macOS shell. Always
/// the client's; the streamed app never sees it.
fn is_release_chord(keyval: gdk::Key, state: gdk::ModifierType) -> bool {
    let chord = gdk::ModifierType::CONTROL_MASK
        | gdk::ModifierType::ALT_MASK
        | gdk::ModifierType::SHIFT_MASK;
    state.contains(chord) && (keyval == gdk::Key::z || keyval == gdk::Key::Z)
}

fn send_key(input: &SharedInput, hardware_keycode: u32, pressed: bool) {
    if let Some(code) = evdev_from_gdk_keycode(hardware_keycode) {
        input.send(&InputEvent::Key { code, pressed });
    }
}

/// A short, mono description of the negotiated stream, for the header bar.
pub fn stream_summary(session: &ActiveSession) -> String {
    match session.stream.as_ref() {
        Some(stream) => format!(
            "{}×{} @ {} · {} kbps",
            stream.width, stream.height, stream.fps, stream.bitrate_kbps
        ),
        // Nothing is negotiated yet. An empty string, not a placeholder: the header should say
        // nothing rather than say something untrue about the stream.
        None => String::new(),
    }
}
