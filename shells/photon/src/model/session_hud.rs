//! The HUD on the app model (U8): what is open, the synced presentation (optimistic, with the
//! answer to the latest change only counting, as the favourite and the default profile do), the
//! display changes and the swap, the verdict poll, and the summon from game input. The rules are
//! `model::hud`'s; this file feeds them the model's clock and core's state.

use quasar_client_core::player::{
    AccountAction, AccountState, AccountStatus, ActiveSession, DisplayUpdate, LibraryState,
    PlaybackPhase, PlayerAction, PlayerState, UiPreferences,
};
use quasar_client_core::session_view::switch::{Switch, SwitchNote, SwitchUpdate};
use uuid::Uuid;

use super::hud::{
    self, AutoHide, Choice, DisplayChange, Dock, GameRow, HudPrefs, HudTab, HudView, Mic, Open,
    Preset, Readout, SwapView,
};
use super::{AppModel, Event, Runtime};
use crate::elements;
use std::rc::Rc;

/// How long the release hint shows at the picture's edge after a capture (design language §6:
/// captured, the picture has no chrome but alerts; the chord stays in the Stream menu).
pub const RELEASE_HINT_MS: u64 = 3_000;

/// The HUD's state on the model, for the session on screen.
#[derive(Debug, Default)]
pub(super) struct HudState {
    /// The session this state belongs to; another one starts afresh.
    session: Option<Uuid>,
    open: Option<Open>,
    /// The person changed the presentation and core has not settled it yet: what is shown.
    pending_prefs: Option<PendingPrefs>,
    prefs_seq: u64,
    /// The preferences were asked for this session.
    prefs_asked: bool,
    pub(super) notice: Option<String>,
    stats_detailed: bool,
    stats_details_open: bool,
    swap: Option<Swap>,
    display: Option<PendingDisplay>,
    display_seq: u64,
    /// When the verdict is next due while Stats is open (model clock, ms).
    verdict_due_ms: u64,
    /// Full screen was asked for; the view toggles the window.
    fullscreen: bool,
    /// When the HUD was last summoned (model clock), for the driver's summon timing.
    summoned_at_ms: Option<u64>,
    /// Game input has been told the summoned HUD has the pads (`GameInput::set_pads_to_ui`).
    pads_to_ui: bool,
    /// The swap's last sequence number: only the answer to the latest press counts.
    swap_seq: u64,
    /// The switch's note (core's `SwitchNote`), shown as a banner over the picture until the
    /// time it holds ([`hud::SWITCH_NEWS_MS`], [`hud::SWITCH_PROBLEM_MS`]).
    switch_note: Option<(SwitchNote, u64)>,
    /// The stream sampled once a second while it plays: the stat cards' sparklines and the
    /// per-second rates (loss, drops, freezes) the signal and the readings use.
    history: hud::StatsHistory,
    /// Until when the transport fallback's note shows (model clock), from the first frame
    /// after the engine left WebTransport; `fallback_note_shown`: whether it is up now.
    fallback_note_until_ms: Option<u64>,
    fallback_note_shown: bool,
    /// The device-health banner: raised and cleared with hysteresis, and put away by a tap.
    health: hud::HealthBanner,
    /// This session has been on screen, and the focus was asked for its picture
    /// ([`AppModel::follow_hud`]).
    focus_asked: bool,
    /// This session took another's place with no screen between them, and has not been on screen
    /// since: the focus is asked onto its picture on every form once it is. Kept from one refresh to
    /// the next, because the change can fall behind a loader: a relaunch after a resume whose host
    /// is gone has no id for a while, and the loader stays over it until the new session comes.
    replaced: bool,
    /// The game has had the input in this session: the model saw a capture, or released one
    /// itself (the summon, Show Stats), or game input asked for the menu (the shortcut while
    /// captured, a pad's Start hold). From then on a menu that closes rests the focus on the
    /// picture, not on the bar's Menu button: the person plays, and the keys that follow a
    /// closing are the game's, also where the menu was opened a second time with no click
    /// between. Never cleared by a closing menu; gone with the session.
    played: bool,
    /// The last session that was `played`. Kept while no session is on screen: one that another
    /// device took, or that was left, comes back under its own id, and core does not give the
    /// game the input by itself a second time (#492).
    played_session: Option<Uuid>,
}

/// Why the session's menu does not open while a game switch shows its scene.
const SWITCH_ON_SCREEN: &str = "a game switch is on screen";

#[derive(Debug, Clone, Copy)]
struct PendingPrefs {
    shown: HudPrefs,
    seq: u64,
    /// The publish count when the worker answered: the shown value goes at the next publish.
    answered_at: Option<u64>,
}

#[derive(Debug, Clone)]
struct Swap {
    seq: u64,
    /// Core's switch model (`session_view::switch`): it decides what the scene shows and when.
    switch: Switch,
    /// The scene now, as core's model last said; `None` once it is gone.
    view: Option<SwapView>,
}

#[derive(Debug, Clone, Copy)]
struct PendingDisplay {
    change: DisplayChange,
    seq: u64,
    answered_at: Option<u64>,
}

impl AppModel {
    /// Hold the host's sound while the screen covers the picture, as the web client does
    /// (`SessionPage`: `holdAudio` until the loader turns see-through, and under the quick-switch
    /// screen): from Play until the loader hands over to the stream, and while a switch is in
    /// flight; and while another app has the sound (Android). Released the moment none of them
    /// holds, with no fade (the web client sets `muted` and
    /// plays on). Said to core once per change ([`super::audio::stream_audio_held`]).
    pub(super) fn follow_stream_audio(&self, runtime: &Rc<dyn Runtime>, state: &PlayerState) {
        let launching = self.launch_covered();
        // While the scene covers a switch going on; a result shown after it has the old game on.
        let swapping = self
            .hud
            .swap
            .as_ref()
            .and_then(|swap| swap.view.as_ref())
            .is_some_and(|view| view.covers_switch())
            || state
                .session_on_screen()
                .is_some_and(|session| session.phase == PlaybackPhase::Swapping);
        self.live.hold_stream_audio(
            runtime,
            super::audio::stream_audio_held(launching, swapping, self.sound_place()),
        );
    }

    /// The session the HUD belongs to: on screen, past the loader and with no failure card.
    fn hud_session(&self) -> Option<(PlayerState, ActiveSession)> {
        let runtime = self.runtime()?;
        let published = runtime.snapshot();
        let session = self.session_shown(&published.state)?.clone();
        if self
            .loading
            .launches
            .loader_view_for(session.app_id)
            .is_some()
        {
            return None;
        }
        Some((std::sync::Arc::unwrap_or_clone(published.state), session))
    }

    /// The summon chord (released: GPUI's binding; captured: core's router asked for it, see
    /// [`Self::take_hud_request`]), the menu's item and the pilot's `hud`: at rest it opens the
    /// bar, open it closes. Captured, it releases first (core's summon).
    pub fn hud_summon(&mut self) -> Result<(), String> {
        if self.hud_session().is_none() {
            return Err("no session on screen".into());
        }
        if self.switch_scene_up() {
            return Err(SWITCH_ON_SCREEN.into());
        }
        if self.captured() {
            // Core's summon releases capture and zeroes the pads; the request it leaves is this.
            self.live.input.summon_hud();
            self.live.input.take_hud_request();
            self.note_played();
            self.hud_open(Some(Open::Bar));
        } else {
            let next = hud::summon(self.hud.open);
            self.hud_open(next);
        }
        Ok(())
    }

    /// Game input asked for the HUD (⌃⌥⇧Q while captured, a pad's Start hold): open the bar.
    /// The view asks on every frame; whether anything changed.
    pub fn take_hud_request(&mut self) -> bool {
        if self.refuse_request_in_switch() {
            return false;
        }
        if !self.live.input.take_hud_request() || self.hud_session().is_none() {
            return false;
        }
        // Also with the menu open already: the game had the input a moment ago, though no
        // refresh may have seen it.
        self.note_played();
        if self.hud.open.is_none() {
            self.hud_open(Some(Open::Bar));
        }
        true
    }

    /// A game switch shows its scene over the picture. The menu is not drawn then, so nothing opens
    /// it: it would stand over the new game, which would have no input (#412).
    fn switch_scene_up(&self) -> bool {
        self.hud
            .swap
            .as_ref()
            .is_some_and(|swap| swap.view.is_some())
    }

    /// Game input asked for the menu while a switch shows its scene: the request is dropped.
    /// Core has released the input for it already, so the game gets back what it had, and the new
    /// one starts with it. Whether there was one.
    fn refuse_request_in_switch(&mut self) -> bool {
        if !self.switch_scene_up() || !self.live.input.take_hud_request() {
            return false;
        }
        // What the last refresh saw: the release that came with the request is not in it.
        if self.capture_since.is_some() {
            self.live.input.engage();
        }
        true
    }

    /// The game has had the input in the session on screen.
    fn note_played(&mut self) {
        self.hud.played = true;
        if self.hud.session.is_some() {
            self.hud.played_session = self.hud.session;
        }
    }

    fn hud_open(&mut self, open: Option<Open>) {
        let was = self.hud.open;
        self.hud.open = open;
        if was.is_none() && open.is_some() {
            self.hud.summoned_at_ms = Some(self.now_ms());
            // Focus to the bar's first control, so keys and Return go on into it.
            self.want_focus = Some(super::FocusTarget::Element(elements::hud_tab(
                HudTab::Games,
            )));
        }
        if let Some(Open::Shelf(tab)) = open {
            if was.and_then(Open::tab) != Some(tab) {
                self.want_focus = Some(super::FocusTarget::Element(elements::hud_tab(tab)));
            }
            if tab == HudTab::Stats {
                self.hud.verdict_due_ms = 0;
            }
        }
        // A section that closes to the bar: its own button, wherever the focus was. A control
        // inside the section is drawn no longer, and a key would go nowhere from there; from a
        // control of the bar, which is still drawn, the focus goes to that button all the same.
        if let (Some(Open::Shelf(tab)), Some(Open::Bar)) = (was, open) {
            self.want_focus = Some(super::FocusTarget::Element(elements::hud_tab(tab)));
        }
        if open.is_none() && was.is_some() {
            // Where the focus rests, but once the game has had the input: the picture.
            let rest = if self.hud.played {
                elements::SESSION_VIDEO
            } else {
                hud::rest_focus(self.form())
            };
            self.want_focus = Some(super::FocusTarget::Element(rest.to_owned()));
        }
        self.sync_hud_pads();
        // A phone or a tablet: the HUD closing gives touch back to the game, captured again (the
        // summon released it), so the trackpad moves and scrolls at once rather than after a tap.
        if open.is_none() && was.is_some() && super::touch::touch_form(self.form()) {
            self.live.input.engage();
        }
    }

    /// The summoned HUD, released, has the pads (spec §6: every control by controller alone):
    /// game input stops forwarding them and the UI's poll reads them. Given back on close, on
    /// capture, and when the session goes.
    fn sync_hud_pads(&mut self) {
        let want = self.hud.open.is_some() && !self.captured() && self.hud.session.is_some();
        if want == self.hud.pads_to_ui {
            return;
        }
        self.hud.pads_to_ui = want;
        self.live.input.set_pads_to_ui(want);
        // Whatever the pads held was held for the game: the menu waits for rest.
        self.ui_pad.reset();
        if want {
            self.ensure_ui_pad_poll();
        }
    }

    /// The HUD's Controller & input section is open (its outputs are kept fresh while it is).
    pub(super) fn hud_input_shown(&self) -> bool {
        self.hud.open.and_then(Open::tab) == Some(HudTab::Input)
    }

    /// Whether the UI's controller poll should run for the HUD.
    pub(super) fn hud_wants_pads(&self) -> bool {
        self.hud.pads_to_ui
    }

    /// One controller input while the HUD has the pads: the d-pad and stick move focus, A presses,
    /// B steps back (shelf to bar, bar to rest), LB / RB step through the sections.
    pub(super) fn hud_ui_input(&mut self, input: super::ui_input::UiInput) {
        use super::ui_input::UiInput;
        use super::UiCommand;
        self.pad_focus = true;
        match input {
            UiInput::Move(direction) => self.ui_commands.push(UiCommand::Move(direction)),
            UiInput::Activate => self.ui_commands.push(UiCommand::Activate),
            UiInput::Back => {
                self.hud_escape();
            }
            // X, Y and Menu are the frame's; the HUD has no game to play or search to open.
            UiInput::Play | UiInput::FocusSearch | UiInput::GameActions | UiInput::Guide => {}
            UiInput::PreviousSection | UiInput::NextSection => {
                let step = if input == UiInput::NextSection { 1 } else { -1 };
                let next = match self.hud.open.and_then(Open::tab) {
                    Some(tab) => tab.step(step),
                    None if step > 0 => HudTab::ALL[0],
                    None => HudTab::ALL[HudTab::ALL.len() - 1],
                };
                self.hud_open(Some(Open::Shelf(next)));
            }
        }
    }

    /// Whether a session the HUD belongs to is on screen.
    pub(super) fn hud_on_screen(&self) -> bool {
        self.hud_session().is_some()
    }

    /// ⇧S while released, and Stream > Show Stats: the Stats section (`hudKeyAction`'s `stats`).
    pub(super) fn hud_show_stats(&mut self) -> Result<(), String> {
        if self.hud_session().is_none() {
            return Err("no session on screen".into());
        }
        if self.switch_scene_up() {
            return Err(SWITCH_ON_SCREEN.into());
        }
        if self.captured() {
            self.live.input.release();
            self.note_played();
        }
        let next = hud::press_tab(self.hud.open, HudTab::Stats);
        self.hud_open(next);
        Ok(())
    }

    /// Escape in the HUD: the shelf closes to the bar, the bar to rest. Never ends a session.
    /// Whether it did anything.
    pub fn hud_escape(&mut self) -> bool {
        if self.hud.open.is_none() {
            return false;
        }
        let next = hud::escape(self.hud.open);
        self.hud_open(next);
        true
    }

    /// The view toggles the window's full screen once (⌃⌘F, the bar's button, the menu).
    pub fn take_fullscreen(&mut self) -> bool {
        std::mem::take(&mut self.hud.fullscreen)
    }

    /// Each frame, once the window's full screen is known ([`Self::set_window_fullscreen`]):
    /// whether the view toggles it now. A session coming on screen enters full screen when
    /// "Launch in full screen" is on, and its end leaves a full screen the launch entered; the
    /// person's own toggles (⌃⌘F, the HUD's button) go through here too, so the launch never
    /// undoes them (`model::window::FullscreenFollow`).
    ///
    /// A session rejoined with no press (a reload, a return from the background) is not a launch:
    /// it asks for nothing (#189), and a browser would refuse it anyway, with no user activation.
    /// Continue playing and Take back are presses that put a session on screen, as Play is, so
    /// they follow the setting.
    pub fn follow_fullscreen(&mut self, in_session: bool) -> bool {
        let manual = self.take_fullscreen();
        let now = self.now_ms();
        let rejoined = self.rejoined_at_press == Some(self.live.presses.get());
        self.fullscreen_follow.follow(
            self.launch_fullscreen,
            in_session && !rejoined,
            self.window_fullscreen,
            manual,
            now,
        )
    }

    /// "Launch in full screen" is on (Account > Stream quality, kept on this Mac).
    pub fn launch_fullscreen(&self) -> bool {
        self.launch_fullscreen
    }

    /// A full screen change is asked of the window or owed to it (its frame is in motion).
    pub fn fullscreen_changing(&self) -> bool {
        self.fullscreen_follow.changing()
    }

    /// The window's full screen is the launch's (its session's end will leave it), not the
    /// person's: not kept as the window's state.
    pub fn launch_entered_fullscreen(&self) -> bool {
        self.fullscreen_follow.entered()
    }

    /// View > Launch Games in Full Screen: flip Account > Stream quality's switch, kept on this
    /// Mac.
    pub fn toggle_launch_fullscreen(&mut self) {
        self.launch_fullscreen = !self.launch_fullscreen;
        self.edits += 1;
        self.save_local_prefs();
    }

    /// "Use relays over TCP" as Account shows it: `None` in the browser, which makes the
    /// connection itself, and in a build that plays nothing. Whether the media runtime uses such
    /// relays (`relay::TcpRelays`) is known only once it has started, which showing a page must not
    /// make it do, so the setting's help says what it needs.
    pub(super) fn tcp_relays_setting(&self) -> Option<bool> {
        use crate::device::Decoders;
        match self.device.decoders() {
            Decoders::Browser(_) | Decoders::Nothing => None,
            Decoders::VideoToolbox | Decoders::Hardware(_) | Decoders::MediaCodec(_) => {
                Some(self.tcp_relays)
            }
        }
    }

    /// Flip Account > Stream quality's "Use relays over TCP": kept on this device, and told to
    /// core at once for the next session.
    pub(super) fn toggle_tcp_relays(&mut self) {
        self.tcp_relays = !self.tcp_relays;
        self.edits += 1;
        self.save_local_prefs();
        if let Some(runtime) = self.runtime() {
            runtime.dispatch(PlayerAction::SetTcpRelays(self.tcp_relays));
        }
    }

    /// Where the window's full screen is headed: a toggle asked this frame, else the change owed
    /// or in flight, else where the view last said it is.
    pub fn fullscreen_heading(&self) -> bool {
        let now = self.now_ms();
        self.fullscreen_follow.heading(self.window_fullscreen, now) != self.hud.fullscreen
    }

    /// The window is in full screen, as the view last said.
    pub fn window_fullscreen(&self) -> bool {
        self.window_fullscreen
    }

    /// The window's frame as kept in this Mac's preferences (read at launch: where it opens).
    pub fn saved_window(&self) -> Option<super::window::SavedWindow> {
        self.saved_window
    }

    /// The window moved, resized, or went in or out of full screen: kept in this Mac's
    /// preferences when it changed (the view calls it once the change has settled, and at quit).
    pub fn keep_window(&mut self, window: super::window::SavedWindow) {
        if self.saved_window != Some(window) {
            self.saved_window = Some(window);
            self.save_local_prefs();
        }
    }

    /// The window is (or is not) in full screen now, as the view reads it each frame: the
    /// session's title bar hides in full screen. Returns whether that changed.
    pub fn set_window_fullscreen(&mut self, fullscreen: bool) -> bool {
        let changed = std::mem::replace(&mut self.window_fullscreen, fullscreen) != fullscreen;
        if changed {
            self.fullscreen_follow.window_changed();
        }
        if changed && !fullscreen {
            self.couch_window_left_fullscreen();
        }
        changed
    }

    /// Follow input capture on the refresh: the release hint's clock starts at a capture and
    /// stops at the release, and starts over when the player reaches for the chord (⌃⌥⇧ held
    /// while captured). Returns whether what the session screen shows changed (the hint's time
    /// is up, or it is back) or the focus was asked for.
    ///
    /// As the game takes the input on the desktop, the focus is asked onto the picture, from
    /// the bar's Menu button, from End session and from the menu that the capture closes alike
    /// (after `follow_hud`, whose closing menu asks for Menu in a session the game had not had
    /// yet). It is also where the session learns that the game has had the input (`played`).
    /// The input may come back with no click, as when the window was left: the keys that follow
    /// are still meant for the game, and from Menu two of them end the session (Shift+Tab,
    /// Space). From the picture they do nothing, and the session's shortcuts work. Off the
    /// desktop the focus rests there anyway.
    pub(super) fn follow_capture(&mut self) -> bool {
        let now = self.now_ms();
        // Before the release that a request came with is seen here.
        self.refuse_request_in_switch();
        let recalled = self.live.input.take_hint_recall();
        match (self.captured(), self.capture_since) {
            // Not over a summoned HUD: it says the chords itself.
            (true, Some(_)) if recalled && self.hud.open.is_none() => {
                self.capture_since = Some((now, false));
                true
            }
            (true, None) => {
                self.capture_since = Some((now, false));
                self.note_played();
                let desktop = self.form().is_desktop();
                if desktop {
                    self.want_focus = Some(super::FocusTarget::Element(
                        elements::SESSION_VIDEO.to_owned(),
                    ));
                }
                desktop
            }
            (false, Some(_)) => {
                self.capture_since = None;
                true
            }
            // Changed once: the first refresh past the hint's end.
            (true, Some((since, false))) if now.saturating_sub(since) >= RELEASE_HINT_MS => {
                self.capture_since = Some((since, true));
                true
            }
            _ => false,
        }
    }

    /// The session screen's chrome cues for `captured`: the release hint for its first
    /// [`RELEASE_HINT_MS`] (a capture the refresh has not seen yet counts as just begun), and
    /// whether the title bar hides (captured, or full screen).
    pub(super) fn chrome_cues(&self, captured: bool) -> (bool, bool) {
        let now = self.now_ms();
        let hint = captured
            && self
                .capture_since
                .is_none_or(|(since, _)| now.saturating_sub(since) < RELEASE_HINT_MS);
        (hint, captured || self.window_fullscreen)
    }

    /// The HUD was summoned at this model time (ms on the model's clock), for the driver.
    pub fn hud_summoned_at_ms(&self) -> Option<u64> {
        self.hud.summoned_at_ms
    }

    /// A full screen toggle is asked and not yet handed to the window. A peek: the one consumer
    /// is [`Self::follow_fullscreen`] (through [`Self::take_fullscreen`]), whichever path calls it
    /// first (a pilot act, a render, a publish); the others find nothing to do.
    pub fn fullscreen_requested(&self) -> bool {
        self.hud.fullscreen
    }

    /// Ask the view to toggle full screen (the bar's button and its menu item, Couch mode's
    /// entering and leaving). Two asks before the next frame cancel out, as two presses would.
    pub fn hud_fullscreen(&mut self) {
        self.hud.fullscreen = !self.hud.fullscreen;
    }

    /// Capture or release the mouse and keyboard (the bar's button, ⌃⌥⇧Z while released).
    pub fn hud_toggle_capture(&mut self) {
        if self.captured() {
            self.live.input.release();
            self.sync_hud_pads();
        } else {
            self.live.input.engage();
            // Capturing closes the HUD (the picture is the point, `setCapture(true)`), once
            // capture actually engaged: a refused engage leaves the menu as it was.
            if self.captured() {
                self.hud_open(None);
            }
        }
    }

    /// A press on one of the HUD's controls (`hud.*`).
    pub(super) fn hud_activate(&mut self, id: &str) -> Result<(), String> {
        let (state, session) = self
            .hud_session()
            .ok_or_else(|| "no session on screen".to_owned())?;
        if let Some(tab) = id.strip_prefix("hud.tab.").and_then(HudTab::parse) {
            let next = hud::press_tab(self.hud.open, tab);
            self.hud_open(next);
            return Ok(());
        }
        match id {
            // End session, as the web client's exit: no confirmation.
            elements::HUD_EXIT => {
                if !self.end_session() {
                    return Err("no runtime".to_owned());
                }
                return Ok(());
            }
            elements::HUD_CLOSE => {
                self.hud_open(None);
                return Ok(());
            }
            elements::HUD_ALERT_DISMISS => {
                self.hud.health.dismiss();
                return Ok(());
            }
            elements::HUD_MENU => {
                self.hud_open(Some(Open::Bar));
                return Ok(());
            }
            elements::HUD_CAPTURE | elements::HUD_INPUT_CAPTURE => {
                self.hud_toggle_capture();
                return Ok(());
            }
            elements::HUD_FULLSCREEN => {
                self.hud_fullscreen();
                return Ok(());
            }
            elements::HUD_MIC => return self.mic_press(&session),
            elements::HUD_MIC_SETTINGS => {
                self.open_mic_settings();
                return Ok(());
            }
            elements::HUD_SOUND_HERE => {
                self.take_sound_back();
                return Ok(());
            }
            elements::HUD_STATS_SIMPLE => {
                self.hud.stats_detailed = false;
                return Ok(());
            }
            elements::HUD_STATS_DETAILED => {
                self.hud.stats_detailed = true;
                return Ok(());
            }
            elements::HUD_STATS_DETAILS => {
                self.hud.stats_details_open = !self.hud.stats_details_open;
                return Ok(());
            }
            elements::HUD_INPUT_SWAP_AB => {
                self.ui_pad.swap_ab = !self.ui_pad.swap_ab;
                self.save_local_prefs();
                return Ok(());
            }
            _ => {}
        }
        if let Some(slug) = id.strip_prefix("hud.output.") {
            let uid = self
                .output_by_slug(slug)
                .ok_or_else(|| format!("no output \"{slug}\""))?;
            return self.choose_output(uid.as_deref());
        }
        if let Some(rest) = id.strip_prefix("hud.games.") {
            let target = Uuid::parse_str(rest).map_err(|_| format!("no game \"{rest}\""))?;
            return self.hud_swap(&state, &session, target);
        }
        if let Some(preset) = Preset::NAMED
            .into_iter()
            .find(|preset| elements::hud_preset(*preset) == id)
        {
            let prefs = self.hud_prefs(&state).with_preset(preset);
            self.hud_set_prefs(prefs);
            return Ok(());
        }
        if let Some(dock) = Dock::ALL
            .into_iter()
            .find(|dock| elements::hud_dock(*dock) == id)
        {
            let prefs = HudPrefs {
                dock,
                ..self.hud_prefs(&state)
            };
            self.hud_set_prefs(prefs);
            return Ok(());
        }
        if let Some(mode) = AutoHide::ALL
            .into_iter()
            .find(|mode| elements::hud_auto_hide(*mode) == id)
        {
            let prefs = HudPrefs {
                auto_hide: mode,
                ..self.hud_prefs(&state)
            };
            self.hud_set_prefs(prefs);
            return Ok(());
        }
        if let Some(change) = display_change(id) {
            return self.hud_display(&session, change);
        }
        Err(format!("unknown HUD control \"{id}\""))
    }

    /// The presentation shown now: the change in flight, else core's confirmed value, else the
    /// defaults.
    pub(super) fn hud_prefs(&self, state: &PlayerState) -> HudPrefs {
        if let Some(pending) = &self.hud.pending_prefs {
            return pending.shown;
        }
        state
            .account
            .ui_preferences
            .value
            .as_ref()
            .map_or_else(HudPrefs::default, HudPrefs::from_core)
    }

    /// Show `prefs` at once and send it; only the answer to the latest change counts, and a
    /// refusal puts core's confirmed value back and says so.
    pub(super) fn hud_set_prefs(&mut self, prefs: HudPrefs) {
        self.hud.prefs_seq += 1;
        let seq = self.hud.prefs_seq;
        self.hud.pending_prefs = Some(PendingPrefs {
            shown: prefs,
            seq,
            answered_at: None,
        });
        self.hud.notice = None;
        let edit = prefs.edit();
        self.on_worker(move |player| {
            if player.account().ui_preferences.value.is_none() {
                player.dispatch(PlayerAction::Account(AccountAction::LoadUiPreferences));
            }
            player.dispatch(PlayerAction::Account(AccountAction::UpdateUiPreferences(
                edit,
            )));
            let account = player.account();
            Event::HudPrefsAnswered {
                seq,
                wanted: prefs,
                now: confirmed_prefs(&account),
            }
        });
    }

    /// The worker answered a presentation change.
    pub(super) fn hud_prefs_answered(&mut self, seq: u64, wanted: HudPrefs, now: Option<HudPrefs>) {
        let publishes = self
            .runtime()
            .map_or(0, |runtime| runtime.snapshot().publishes);
        let Some(pending) = self.hud.pending_prefs.as_mut() else {
            return;
        };
        if pending.seq != seq {
            return;
        }
        pending.answered_at = Some(publishes);
        match now {
            Some(now) if now == wanted => pending.shown = now,
            Some(now) => {
                pending.shown = now;
                self.hud.notice = Some(PREFS_REFUSED.into());
            }
            None => {
                self.hud.pending_prefs = None;
                self.hud.notice = Some(PREFS_REFUSED.into());
            }
        }
    }

    /// `PATCH /v1/sessions/{id}/display` for one choice, shown at once (`displayBusy` while out).
    fn hud_display(
        &mut self,
        session: &ActiveSession,
        change: DisplayChange,
    ) -> Result<(), String> {
        if session.phase != PlaybackPhase::Playing {
            return Err("a display change needs the stream to be playing".into());
        }
        if self
            .hud
            .display
            .is_some_and(|pending| pending.answered_at.is_none())
        {
            return Err("a display change is already out".into());
        }
        let update = match change {
            DisplayChange::Stream(w, h) => DisplayUpdate {
                stream_width: Some(w),
                stream_height: Some(h),
                ..DisplayUpdate::default()
            },
            DisplayChange::Render(w, h) => DisplayUpdate {
                render_width: Some(w),
                render_height: Some(h),
                ..DisplayUpdate::default()
            },
            DisplayChange::Scale(scale) => DisplayUpdate {
                ui_scale: Some(scale.get()),
                ..DisplayUpdate::default()
            },
        };
        self.hud.display_seq += 1;
        let seq = self.hud.display_seq;
        self.hud.display = Some(PendingDisplay {
            change,
            seq,
            answered_at: None,
        });
        self.hud.notice = None;
        let session_id = session.id;
        self.on_worker(move |player| {
            player.dispatch(PlayerAction::Account(AccountAction::UpdateSessionDisplay(
                update.clone(),
            )));
            let ok = display_acked(&player.account(), session_id, &update);
            Event::HudDisplayAnswered { seq, ok }
        });
        Ok(())
    }

    pub(super) fn hud_display_answered(&mut self, seq: u64, ok: bool) {
        let publishes = self
            .runtime()
            .map_or(0, |runtime| runtime.snapshot().publishes);
        let Some(pending) = self.hud.display.as_mut() else {
            return;
        };
        if pending.seq != seq {
            return;
        }
        if ok {
            pending.answered_at = Some(publishes);
        } else {
            self.hud.display = None;
            self.hud.notice =
                Some("The host did not take that display change; the stream is as it was.".into());
        }
    }

    /// Switch game: `POST /v1/sessions/{id}/swap`, the loader's scene from the press until core
    /// has the new app on the stream.
    fn hud_swap(
        &mut self,
        state: &PlayerState,
        session: &ActiveSession,
        target: Uuid,
    ) -> Result<(), String> {
        if target == session.app_id {
            return Err("that game is already playing".into());
        }
        if self
            .hud
            .swap
            .as_ref()
            .is_some_and(|swap| swap.switch.in_flight())
            || session.phase == PlaybackPhase::Swapping
        {
            return Err("a switch is already in progress".into());
        }
        if session.phase != PlaybackPhase::Playing {
            return Err("a switch needs the stream to be playing".into());
        }
        self.hud.swap_seq += 1;
        let seq = self.hud.swap_seq;
        let now = self.now_ms();
        let mut switch = Switch::new(target, AppModel::app_name(state, target), now);
        let view = switch.observe(Some(session), now).view;
        self.hud.swap = Some(Swap { seq, switch, view });
        self.hud_open(None);
        self.hud.notice = None;
        self.on_worker(move |player| {
            player.dispatch(PlayerAction::SwapApp { app_id: target });
            let (phase, problem) = player.swap_answer();
            Event::HudSwapAnswered {
                seq,
                accepted: phase == Some(PlaybackPhase::Swapping),
                problem,
            }
        });
        Ok(())
    }

    /// The worker answered a swap: core took it (phase `Swapping`), or refused it with a problem.
    pub(super) fn hud_swap_answered(&mut self, seq: u64, accepted: bool, problem: Option<String>) {
        let now = self.now_ms();
        let Some(swap) = self.hud.swap.as_mut().filter(|swap| swap.seq == seq) else {
            return;
        };
        let update = swap.switch.answered(accepted, problem.as_deref(), now);
        self.apply_switch(update);
    }

    /// Take what core's switch model said: the scene, and its note as a banner over the picture
    /// (shown on every form, captured or not). Whether anything shown changed.
    fn apply_switch(&mut self, update: SwitchUpdate) -> bool {
        let Some(swap) = self.hud.swap.as_mut() else {
            return false;
        };
        let mut changed = false;
        if update.view.is_some() || swap.view.is_some() {
            changed = swap.view != update.view;
            swap.view = update.view;
        }
        if swap.switch.is_done() && swap.view.is_none() {
            self.hud.swap = None;
            changed = true;
        }
        if let Some(note) = update.note {
            let lasts = if note.is_problem() {
                hud::SWITCH_PROBLEM_MS
            } else {
                hud::SWITCH_NEWS_MS
            };
            self.hud.switch_note = Some((note, self.now_ms() + lasts));
            changed = true;
        }
        changed
    }

    /// The switch's note, while its banner shows.
    pub(super) fn switch_note(&self) -> Option<&SwitchNote> {
        self.hud
            .switch_note
            .as_ref()
            .filter(|(_, until)| self.now_ms() < *until)
            .map(|(note, _)| note)
    }

    /// On every refresh: start afresh for a new session, ask for the preferences once, poll the
    /// verdict while Stats is open, follow a swap, close the HUD when input is captured, and let
    /// answered changes go at the next publish. Whether anything shown changed.
    pub(super) fn follow_hud(&mut self, state: &PlayerState, publishes: u64) -> bool {
        let Some(session) = self.session_shown(state).cloned() else {
            let had = self.hud.session.is_some();
            self.reset_hud(None);
            return had;
        };
        let mut changed = false;
        if self.hud.session != session.id {
            // Another session in this one's place, with no screen between them. Kept until the
            // new one is on screen: a loader may cover it on this refresh and on later ones (a
            // relaunch behind the loader has no id for a while).
            let replaced = self.hud.session.is_some() || self.hud.replaced;
            self.reset_hud(session.id);
            self.hud.replaced = replaced;
            changed = true;
        }
        // A session comes on screen with its menu closed, also where another one's was open: a swap from
        // the server, or an end. The focus is still at what was pressed last, End session perhaps, and
        // the next Return would end this one. On the desktop the model asks for nothing when a session
        // starts: the view gives the focus to the picture if nothing that is drawn has it (`view::ring`,
        // `Keys::place`). It does ask when a session takes another's place: End session is drawn all
        // the while there, and what was chosen for the old session is not chosen for the new one. It
        // asks for the picture, on every form, not for the bar's Menu button: nobody opened this
        // session's menu, and End session is one step from Menu.
        if !self.hud.focus_asked && self.hud_on_screen() {
            self.hud.focus_asked = true;
            let replaced = std::mem::take(&mut self.hud.replaced);
            let form = self.form();
            if self.hud.open.is_none() && (replaced || !form.is_desktop()) {
                self.want_focus.get_or_insert_with(|| {
                    super::FocusTarget::Element(elements::SESSION_VIDEO.to_owned())
                });
                changed = true;
            }
        }
        let runtime = self.runtime();
        if !self.hud.prefs_asked && session.phase == PlaybackPhase::Playing {
            self.hud.prefs_asked = true;
            if let Some(runtime) = &runtime {
                runtime.dispatch(PlayerAction::Account(AccountAction::LoadUiPreferences));
            }
        }
        if self.captured() && self.hud.open.is_some() {
            self.hud_open(None);
            changed = true;
        }
        self.sync_hud_pads();
        let now = self.now_ms();
        // The engine left WebTransport for WebRTC (OF2-P): a note over the picture for a few
        // seconds once it plays, then gone; the stream is never held for it.
        if session.transport_fallback.is_some()
            && session.phase == PlaybackPhase::Playing
            && self.hud.fallback_note_until_ms.is_none()
        {
            self.hud.fallback_note_until_ms = Some(now + hud::FALLBACK_NOTE_MS);
        }
        let note = self
            .hud
            .fallback_note_until_ms
            .is_some_and(|until| now < until);
        if note != self.hud.fallback_note_shown {
            self.hud.fallback_note_shown = note;
            changed = true;
        }
        if session.phase == PlaybackPhase::Playing
            && self.hud.history.observe(now, &Readout::of(state, &session))
        {
            changed = true;
        }
        if session.phase == PlaybackPhase::Playing {
            if self.hud.health.observe(now, hud::device_health(&session)) {
                changed = true;
            }
        } else {
            // No readings across the gap, so a bad window after it is not timed from before it.
            self.hud.health.pause();
        }
        if self.hud.health.expire(now) {
            changed = true;
        }
        if self.hud.open.and_then(Open::tab) == Some(HudTab::Stats)
            && session.phase == PlaybackPhase::Playing
            && now >= self.hud.verdict_due_ms
        {
            self.hud.verdict_due_ms = now + hud::VERDICT_POLL_MS;
            if let Some(runtime) = &runtime {
                runtime.dispatch(PlayerAction::Account(AccountAction::LoadSessionVerdict));
            }
        }
        // The switch, as core's model follows it on the session: the scene, then "Now playing"
        // or why it did not happen, as a toast that outlives the scene on every form.
        if let Some(swap) = self.hud.swap.as_mut() {
            let update = swap.switch.observe(Some(&session), now);
            changed |= self.apply_switch(update);
            // The scene steps aside while the stream reconnects, and the menu can be opened then.
            // It is not left open under the scene when that is back.
            if self.hud.open.is_some() && self.switch_scene_up() {
                self.hud_open(None);
                changed = true;
            }
        }
        if self
            .hud
            .switch_note
            .as_ref()
            .is_some_and(|(_, until)| now >= *until)
        {
            self.hud.switch_note = None;
            changed = true;
        }
        if self
            .hud
            .pending_prefs
            .is_some_and(|pending| pending.answered_at.is_some_and(|at| at < publishes))
        {
            self.hud.pending_prefs = None;
            changed = true;
        }
        if self
            .hud
            .display
            .is_some_and(|pending| pending.answered_at.is_some_and(|at| at < publishes))
        {
            self.hud.display = None;
            changed = true;
        }
        changed
    }

    /// Start the HUD afresh for `session` (or none). The sequence counters carry on, so a late
    /// answer to the last session's change cannot match this one's; the pads go back to the game.
    fn reset_hud(&mut self, session: Option<Uuid>) {
        let old = std::mem::take(&mut self.hud);
        self.hud = HudState {
            session,
            played: session.is_some() && session == old.played_session,
            played_session: old.played_session,
            prefs_seq: old.prefs_seq,
            display_seq: old.display_seq,
            swap_seq: old.swap_seq,
            pads_to_ui: old.pads_to_ui,
            ..HudState::default()
        };
        self.live.forget_pill();
        self.sync_hud_pads();
    }

    /// The HUD's props for the session on screen.
    pub(super) fn hud_view(&self, state: &PlayerState, session: &ActiveSession) -> HudView {
        let readout = Readout::of(state, session).with_rates(&self.hud.history);
        let prefs = self.hud_prefs(state);
        let captured = self.captured();
        let swap = self.hud.swap.as_ref().and_then(|swap| swap.view.clone());
        let level = hud::level(self.hud.open, &prefs, captured, swap.is_some());
        let tab = self.hud.open.and_then(Open::tab);
        let games = match &state.library {
            LibraryState::Ready { items, .. } => {
                let mut rows: Vec<GameRow> = items
                    .iter()
                    .map(|item| GameRow {
                        app_id: item.id,
                        name: item.name.clone(),
                        current: item.id == session.app_id,
                        art: quasar_client_core::artwork::tile_art(
                            item.cover_url.as_deref(),
                            item.hero_url.as_deref(),
                        ),
                    })
                    .collect();
                rows.sort_by_key(|row| !row.current);
                rows
            }
            _ => Vec::new(),
        };
        let swapping = swap.is_some() || session.phase == PlaybackPhase::Swapping;
        let mut view = HudView {
            level,
            tab,
            prefs,
            title: AppModel::app_name(state, session.app_id),
            codec: readout.codec,
            signal: hud::signal(&readout),
            figures: hud::figures(&readout),
            captured,
            mic: Mic::of(self.mic_state(session), self.form()).pending(self.mic_pending(session)),
            prefs_saving: self
                .hud
                .pending_prefs
                .is_some_and(|pending| pending.answered_at.is_none()),
            notice: self.hud.notice.clone(),
            alerts: {
                let mut alerts = self.with_rejoin(hud::alerts(
                    state,
                    session,
                    &readout,
                    self.hud.health.shown(),
                    self.form(),
                ));
                // The chosen output went mid-session (U12): said over the picture, as a toast
                // is over the frame.
                if let Some(reason) = session
                    .transport_fallback
                    .as_deref()
                    .filter(|_| self.hud.fallback_note_shown)
                {
                    alerts.push(hud::transport_fallback_alert(reason));
                }
                // The game switcher's news, or why it did not happen.
                if let Some(note) = self.switch_note() {
                    alerts.push(hud::switch_alert(note));
                }
                if let Some(toast) = self.notes.launch_refused() {
                    alerts.push(hud::Alert {
                        kind: hud::AlertKind::Launch,
                        tone: hud::Tone::Warning,
                        title: toast.title.clone(),
                        message: toast.body.clone(),
                        figure: None,
                        dismissable: false,
                    });
                }
                if let Some(toast) = self.audio_toast() {
                    alerts.push(hud::Alert {
                        kind: hud::AlertKind::Audio,
                        tone: hud::Tone::Warning,
                        title: toast.title.clone(),
                        message: toast.body.clone(),
                        figure: None,
                        dismissable: false,
                    });
                }
                alerts
            },
            swap,
            games: if swapping { Vec::new() } else { games },
            stats_detailed: self.hud.stats_detailed,
            stats_details_open: self.hud.stats_details_open,
            cards: hud::stat_cards(&readout, &self.hud.history),
            rows: hud::stat_rows(&readout),
            connection: quasar_client_core::session_view::connection::lines(&state.connection),
            verdict: state
                .account
                .session_verdict
                .value
                .as_ref()
                .filter(|verdict| Some(verdict.session_id) == session.id)
                .map(|verdict| hud::verdict_line(verdict, &readout)),
            stream_choices: Vec::new(),
            render_choices: Vec::new(),
            scale_choices: Vec::new(),
            display_busy: self
                .hud
                .display
                .is_some_and(|pending| pending.answered_at.is_none()),
            display_note: None,
            display_notes: Default::default(),
            pads: self.ui_pad.connected(),
            swap_ab: self.ui_pad.swap_ab,
            region_w: self.last_region().map(|region| region.width),
            controls: hud::HudControls::of(self.form(), self.audio_platform.can_capture()),
            below: false,
            sound_elsewhere: self.sound_place() != super::audio::SoundPlace::Here,
            // What plays now is the selected row: System default while a chosen device is gone.
            outputs: {
                let playing = self.audio_effective().uid();
                self.output_rows()
                    .into_iter()
                    .filter(|row| !row.missing)
                    .map(|row| Choice {
                        id: elements::hud_output(row.uid.as_deref()),
                        selected: row.uid == playing,
                        label: super::audio::short_label(&row),
                        enabled: true,
                    })
                    .collect()
            },
        };
        self.fill_display(&mut view, state, session);
        view
    }

    /// The Display section's three rows: stream sizes (the session's rungs), render sizes and
    /// interface scales, each with the value in force (the change in flight, else core's last
    /// acknowledged value, else the session's own).
    fn fill_display(&self, view: &mut HudView, state: &PlayerState, session: &ActiveSession) {
        let Some(stream) = session.stream.as_ref() else {
            view.display_note = Some(
                "This session did not report a stream size, so its display controls are \
                 unavailable."
                    .into(),
            );
            return;
        };
        let acked = state
            .account
            .session_display
            .value
            .as_ref()
            .filter(|display| Some(display.session_id) == session.id);
        let pending = self.hud.display.map(|pending| pending.change);
        let busy = view.display_busy || session.phase != PlaybackPhase::Playing;
        let current_stream = match pending {
            Some(DisplayChange::Stream(w, h)) => (w, h),
            _ => acked
                .and_then(|d| d.stream_width.zip(d.stream_height))
                .or(stream.external_width.zip(stream.external_height))
                .unwrap_or((stream.width, stream.height)),
        };
        let resizable = stream.external_resize_supported != Some(false);
        if stream.rungs.len() > 1 {
            view.stream_choices = stream
                .rungs
                .iter()
                .map(|&(w, h)| Choice {
                    id: elements::hud_stream(w, h),
                    label: format!("{w}×{h}"),
                    selected: (w, h) == current_stream,
                    enabled: resizable && !busy,
                })
                .collect();
        }
        view.display_notes = hud::display_notes(
            current_stream,
            stream.rungs.len(),
            resizable,
            stream.external_owner == Some(quasar_client_core::player::ExternalOwner::Auto),
        );
        let current_render = match pending {
            Some(DisplayChange::Render(w, h)) => (w, h),
            _ => acked
                .and_then(|d| d.render_width.zip(d.render_height))
                .or(stream.render_width.zip(stream.render_height))
                .unwrap_or((stream.width, stream.height)),
        };
        view.render_choices = hud::render_options(stream.width, stream.height)
            .into_iter()
            .enumerate()
            .map(|(index, (w, h))| Choice {
                id: elements::hud_render(w, h),
                label: if index == 0 {
                    format!("Match stream ({w}×{h})")
                } else {
                    format!("{w}×{h}")
                },
                selected: (w, h) == current_render,
                enabled: !busy,
            })
            .collect();
        let current_scale = match pending {
            Some(DisplayChange::Scale(scale)) => Some(scale),
            _ => acked
                .and_then(|d| d.ui_scale)
                .and_then(quasar_client_core::player::UiScale::from_f64)
                .or(stream.ui_scale),
        };
        let shown_scale =
            current_scale.or_else(|| quasar_client_core::player::UiScale::from_f64(1.0));
        view.scale_choices = hud::scale_options(current_scale)
            .into_iter()
            .map(|scale| Choice {
                id: elements::hud_scale(hud::scale_percent(scale)),
                label: format!("{}%", hud::scale_percent(scale)),
                selected: Some(scale) == shown_scale,
                enabled: !busy,
            })
            .collect();
    }
}

/// Whether core's acknowledged display for `session` holds what `update` asked for (a refusal
/// or a change core turned away leaves it as it was).
fn display_acked(account: &AccountState, session: Option<Uuid>, update: &DisplayUpdate) -> bool {
    let resource = &account.session_display;
    if resource.status != AccountStatus::Ready {
        return false;
    }
    let Some(display) = resource
        .value
        .as_ref()
        .filter(|display| Some(display.session_id) == session)
    else {
        return false;
    };
    let same = |asked: Option<u32>, held: Option<u32>| asked.is_none() || asked == held;
    same(update.render_width, display.render_width)
        && same(update.render_height, display.render_height)
        && same(update.stream_width, display.stream_width)
        && same(update.stream_height, display.stream_height)
        && update
            .ui_scale
            .is_none_or(|scale| display.ui_scale == Some(scale))
}

pub(super) const PREFS_REFUSED: &str =
    "Couldn't save the HUD layout. The server did not take it; try again.";

/// What core's preferences say after a change: `None` when the change failed (then the
/// confirmed value is put back by the caller).
fn confirmed_prefs(account: &AccountState) -> Option<HudPrefs> {
    let prefs = &account.ui_preferences;
    if prefs.status == AccountStatus::Failed {
        return None;
    }
    Some(
        prefs
            .value
            .as_ref()
            .map_or_else(HudPrefs::default, |value: &UiPreferences| {
                HudPrefs::from_core(value)
            }),
    )
}

/// The display change a Display choice's id names.
fn display_change(id: &str) -> Option<DisplayChange> {
    let size = |rest: &str| -> Option<(u32, u32)> {
        let (w, h) = rest.split_once('x')?;
        Some((w.parse().ok()?, h.parse().ok()?))
    };
    if let Some(rest) = id.strip_prefix("hud.display.stream.") {
        let (w, h) = size(rest)?;
        return Some(DisplayChange::Stream(w, h));
    }
    if let Some(rest) = id.strip_prefix("hud.display.render.") {
        let (w, h) = size(rest)?;
        return Some(DisplayChange::Render(w, h));
    }
    if let Some(rest) = id.strip_prefix("hud.display.scale.") {
        let percent: u32 = rest.parse().ok()?;
        return quasar_client_core::player::UiScale::from_f64(f64::from(percent) / 100.0)
            .map(DisplayChange::Scale);
    }
    None
}
