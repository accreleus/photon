//! The Account page on the model (U10): entering it, its presses and fields, its saves and
//! their answers. The rules and the page are [`super::account`]'s; this file connects them to
//! the runtime, core's account state and the frame's focus.
//!
//! Every server write is optimistic: the page shows the change at once, the worker sends it,
//! and only the answer to the latest change of a kind counts (a sequence number). A refusal keeps
//! the attempted choice shown, with Retry and the server's words under Details, until a retry,
//! another change in its section or the next visit; an accepted change gives way to core's value
//! at the next publish.

use quasar_client_core::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, PoisonError};

use quasar_client_core::player::{
    AccountAction, AccountState, AccountStatus, DeviceRecord, FieldKind, FieldUpdate,
    PasswordChange, PasswordChangeFailure, PasswordChangeState, PlayerAction, PlayerProblem,
    PlayerState, ProblemKind, ProfilePreferencesPatch, RegionInputPatch, SettingBinding,
    SettingValue, SettingsEditError, SteamDialogs,
};
use quasar_client_core::storage::ListStore;
use uuid::Uuid;

use super::account::described::Press;
use super::account::{
    self, account_page, keyboard_for, picker_rows, Account, AccountInput, DialogState, LocalPrefs,
    PasswordDraft, Pending, PickerKind, Section, Shown, ThemeChoice, Tone,
};
use super::hud::{AutoHide, Dock, Preset};
use super::{AppModel, Event, FocusTarget};

/// The words the HUD's own refusal uses; the overlay section shows it too.
use super::session_hud::PREFS_REFUSED;

/// Appended to a region or input save that closed an idle Steam (control-api.md §Saving ends
/// an idle Steam).
const IDLE_STEAM_CLOSED: &str = " Your idle Steam was closed so it picks this up.";
const SAVED: &str = "Saved. Applies from your next launch.";

/// What a password change came to, without either password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasswordOutcome {
    Changed,
    Refused(String),
}

/// A worker's answer to an Account write. It reaches the model as [`Event::Account`], stamped
/// with the account epoch it was sent in ([`AppModel::on_account_worker`]).
#[derive(Debug, Clone, PartialEq)]
pub enum AccountAnswer {
    /// A save (`seq`): whether core took it, its problem's message, and whether the server
    /// closed an idle Steam for it.
    Saved {
        seq: u64,
        ok: bool,
        message: Option<String>,
        /// A refusal in plain words, from core's typed problem (never the message).
        cause: Option<String>,
        /// The refusal is one a Retry can cure (not a dead sign-in, plain HTTP, an old client).
        retry: bool,
        /// A Retry found the server's value changed since the attempt: nothing was sent.
        stale: bool,
        parked_stopped: bool,
    },
    /// A device's revoke.
    Revoked { device: Uuid, error: Option<String> },
    /// An End from My sessions.
    Ended {
        session: Uuid,
        error: Option<String>,
    },
    /// A password change (never either password).
    Password { seq: u64, outcome: PasswordOutcome },
}

/// Where this Mac's preferences go, and the order they went in. Every save takes the next
/// number; a write happens only if its number is newer than the last one written, checked and
/// written under one lock, so a save queued earlier and run late (or a write made here at quit
/// while an older one is still queued) never replaces a newer file.
#[derive(Clone)]
pub(super) struct PrefsSink {
    store: Arc<dyn ListStore>,
    next: Arc<AtomicU64>,
    written: Arc<Mutex<u64>>,
}

impl PrefsSink {
    pub(super) fn new(store: Arc<dyn ListStore>) -> Self {
        PrefsSink {
            store,
            next: Arc::default(),
            written: Arc::default(),
        }
    }

    /// Write save `seq`'s `bytes`, unless a newer save is already written.
    pub(super) fn write(&self, seq: u64, bytes: &[u8]) {
        let mut written = self.written.lock().unwrap_or_else(PoisonError::into_inner);
        if seq <= *written {
            return;
        }
        match self.store.write(bytes) {
            Ok(()) => *written = seq,
            Err(error) => crate::log_line!("photon: preferences not saved: {error}"),
        }
    }
}

impl AppModel {
    // --- kept on this Mac --------------------------------------------------------------------

    /// The theme the browse surfaces are drawn in (Account > Appearance), kept on this Mac.
    pub fn theme_choice(&self) -> ThemeChoice {
        self.couch.theme(self.account.theme)
    }

    /// The text size every frame draws text at (Account > Appearance), `system` being macOS's
    /// own multiplier (`theme::system_text_scale`).
    pub fn text_scale(&self, system: f32) -> f32 {
        self.account.text_size.scale(system)
    }

    /// Where this Mac's preferences live (the platform's file next to the server list). Read at
    /// once: an unreadable or absent file is the defaults.
    pub fn set_preferences_store(&mut self, store: Box<dyn ListStore>) {
        let prefs = match store.read() {
            Ok(Some(bytes)) => LocalPrefs::decode(&bytes),
            Ok(None) => LocalPrefs::default(),
            Err(error) => {
                crate::log_line!("photon: preferences not read: {error}");
                LocalPrefs::default()
            }
        };
        self.account.theme = prefs.theme;
        self.account.text_size = prefs.text_size;
        self.ui_pad.swap_ab = prefs.swap_ab;
        self.launch_fullscreen = prefs.launch_fullscreen;
        self.tcp_relays = prefs.tcp_relays;
        self.saved_window = prefs.window;
        self.set_saved_output(prefs.audio_output);
        self.set_touch_prefs(prefs.touch);
        self.prefs_store = Some(PrefsSink::new(Arc::from(store)));
    }

    /// Write this Mac's preferences (small; the store replaces the file whole, and a failure is
    /// logged and the run goes on). On the storage thread: the write is synced to disk, 7–15 ms
    /// the press would otherwise wait for (CF-3); quitting drains the queue. Written here only
    /// when the storage thread takes nothing (quitting). Each save is numbered and a write never
    /// replaces a newer one ([`PrefsSink`]), whichever thread gets there first.
    pub(super) fn save_local_prefs(&self) {
        let Some(sink) = &self.prefs_store else {
            return;
        };
        let prefs = LocalPrefs {
            theme: self.account.theme,
            text_size: self.account.text_size,
            swap_ab: self.ui_pad.swap_ab,
            launch_fullscreen: self.launch_fullscreen,
            tcp_relays: self.tcp_relays,
            window: self.saved_window,
            audio_output: self.chosen_output().cloned(),
            touch: self.touch_prefs(),
        };
        let bytes = Arc::new(prefs.encode());
        let seq = sink.next.fetch_add(1, Ordering::SeqCst) + 1;
        let (queued, kept) = (sink.clone(), Arc::clone(&bytes));
        if self.local.run(move || queued.write(seq, &kept)).is_err() {
            sink.write(seq, &bytes);
        }
    }

    /// Wait for the preferences queued so far to be written (tests read the file next).
    #[cfg(test)]
    pub(crate) fn flush_local_prefs(&self) {
        assert!(self
            .local
            .flush(quasar_client_core::timing::Duration::from_secs(5)));
    }

    /// The number the next preferences save takes, and the newest written (tests).
    #[cfg(test)]
    pub(crate) fn prefs_seqs(&self) -> Option<(u64, u64)> {
        self.prefs_store.as_ref().map(|sink| {
            (
                sink.next.load(Ordering::SeqCst),
                *sink.written.lock().unwrap_or_else(PoisonError::into_inner),
            )
        })
    }

    // --- the account epoch -------------------------------------------------------------------

    /// A sign-out, a server change, another server or a new sign-in: the page starts again
    /// (this Mac's theme and A/B swap kept), and every answer still out is dropped when it
    /// arrives ([`AccountUi::reset`]).
    pub(super) fn reset_account(&mut self) {
        self.account.reset();
    }

    /// Run `job` on the live runtime's worker; its answer comes back stamped with the account
    /// epoch now.
    fn on_account_worker(
        &self,
        job: impl FnOnce(&mut dyn crate::runtime::WorkerPlayer) -> AccountAnswer + Send + 'static,
    ) {
        let epoch = self.account.epoch;
        self.on_worker(move |player| Event::Account {
            epoch,
            answer: job(player),
        });
    }

    /// An answer from the worker: acted on only if it belongs to the account epoch now.
    pub(super) fn account_answered(&mut self, epoch: u64, answer: AccountAnswer) {
        if epoch != self.account.epoch {
            return;
        }
        match answer {
            AccountAnswer::Saved {
                seq,
                ok,
                message,
                cause,
                retry,
                stale,
                parked_stopped,
            } => {
                if stale {
                    self.account_stale(seq);
                } else {
                    self.account_saved(seq, ok, message, cause, retry, parked_stopped);
                }
            }
            AccountAnswer::Revoked { device, error } => self.account_revoked(device, error),
            AccountAnswer::Ended { session, error } => self.account_ended(session, error),
            AccountAnswer::Password { seq, outcome } => self.account_password(seq, outcome),
        }
    }

    // --- entering and drawing ----------------------------------------------------------------

    /// The Account route was entered: read everything the page shows, once per visit, and focus
    /// the selected section's row.
    pub(super) fn account_enter(&mut self) {
        self.account.dialog = None;
        // On a compact width a visit starts at the section list.
        self.account.drilled = false;
        // A save refused on an earlier visit gives way to what the server holds now.
        self.drop_failed(None);
        // Nothing typed on an earlier visit is still there.
        self.account.password.forget();
        self.account.text_drafts.clear();
        if let Some(runtime) = self.runtime() {
            for action in [
                AccountAction::LoadProfile,
                AccountAction::LoadDevices,
                AccountAction::LoadUiPreferences,
                AccountAction::LoadRegionInput,
                AccountAction::LoadSettingsDescriptor,
                AccountAction::LoadProfilePreferences,
                AccountAction::LoadStorage,
            ] {
                runtime.dispatch(PlayerAction::Account(action));
            }
            runtime.dispatch(PlayerAction::LoadProfiles);
        }
        self.discover_sessions();
        self.want_focus = Some(FocusTarget::Element(self.account.section.id()));
    }

    /// The page for the published `state`.
    pub(super) fn account_screen(&self, state: &PlayerState) -> Account {
        let sessions = state
            .resumable_sessions
            .iter()
            .filter(|record| !self.life.is_ended(record.id))
            .cloned()
            .collect();
        let email = state
            .authentication
            .account()
            .map(|account| account.email.clone())
            .unwrap_or_default();
        let mut page = account_page(&AccountInput {
            account: &state.account,
            profiles: &state.profiles,
            library: &state.library,
            sessions,
            ui: &self.account,
            hud: self.hud_prefs(state),
            hud_notice: self
                .hud
                .notice
                .as_deref()
                .filter(|notice| *notice == PREFS_REFUSED)
                .map(str::to_owned),
            swap_ab: self.ui_pad.swap_ab,
            launch_fullscreen: self.launch_fullscreen,
            tcp_relays: self.tcp_relays_setting(),
            form: self.form(),
            couch: self.couch.on(),
            home_couch: self.home_enters_couch(),
            now_ms: self.clock.unix_ms(),
            stream_live: state.session_on_screen().is_some(),
            can_resume: self.can_play && self.launch_refused().is_none(),
            email,
            audio: self.audio_input(),
        });
        page.layout = self.account_layout();
        page
    }

    /// How the Account page is laid out now: the window's width and fold, and whether a section
    /// is open over the list on a compact width (`account::account_layout`).
    pub(super) fn account_layout(&self) -> account::AccountLayout {
        // The split's minimum is in token points: an iPad's window points over its layout
        // scale (1.13), so 600 to 678 points wide take turns as a phone does.
        let form = self.layout_form();
        account::account_layout(
            self.live.viewport.get().map(|(width, height)| {
                let scale = crate::design::applied_layout_scale(form, width as f32, height as f32);
                width / f64::from(scale.max(f32::EPSILON))
            }),
            self.posture(),
            self.account.drilled,
        )
    }

    /// Back from a section's card to the section list where they take turns (a compact width):
    /// focus on the section's row. Whether there was a card to leave.
    pub(super) fn account_to_list(&mut self) -> bool {
        if self.route() != super::nav::Route::Account
            || self.account_layout() != account::AccountLayout::Card
        {
            return false;
        }
        // The card is left for the list: the password form ends, and nothing typed into it
        // stays, whichever section is opened next.
        self.account.password.clear();
        self.end_password_form();
        self.account.drilled = false;
        self.want_focus = Some(FocusTarget::Element(self.account.section.id()));
        true
    }

    /// The Account route was left (another route, a session starting): what was typed into the
    /// password and described text fields goes. The palette over the page leaves nothing: the
    /// page is still the one on screen behind it.
    pub(super) fn account_left(&mut self) {
        self.account.password.forget();
        self.account.text_drafts.clear();
        self.end_password_form();
    }

    /// The page as on screen now, if the Account route is.
    fn account_shown(&self) -> Option<Account> {
        match self.screen() {
            crate::screens::Screen::Frame(crate::screens::Frame {
                page: crate::screens::Page::Account(account),
                ..
            }) => Some(account),
            _ => None,
        }
    }

    // --- presses -----------------------------------------------------------------------------

    /// Press the Account page's element `id` as its click does.
    pub(super) fn account_activate(&mut self, id: &str) -> Result<(), String> {
        if let Some(section) = id.strip_prefix("account.section.").and_then(Section::parse) {
            return self.select_section(section);
        }
        if id == account::ACCOUNT_BACK {
            return if self.account_to_list() {
                Ok(())
            } else {
                Err("the section list is already shown".into())
            };
        }
        if let Some((section, what)) = id
            .strip_prefix("account.save.")
            .and_then(|rest| rest.split_once('.'))
        {
            let section = Section::parse(section).ok_or("unknown section")?;
            return match what {
                "retry" => self.retry_saves(section),
                "details" => {
                    if self.account.failed(section).next().is_none() {
                        return Err("no refused save there".into());
                    }
                    self.account.details = match self.account.details {
                        Some(open) if open == section => None,
                        _ => Some(section),
                    };
                    Ok(())
                }
                _ => Err(format!("unknown save control {what}")),
            };
        }
        if let Some(rest) = id.strip_prefix("account.pick.") {
            if let Ok(index) = rest.parse::<usize>() {
                return self.pick(index);
            }
        }
        if let Some(rest) = id.strip_prefix("account.devices.") {
            let (device, what) = rest.split_once('.').ok_or("unknown device control")?;
            let device = Uuid::parse_str(device).map_err(|e| e.to_string())?;
            return self.device_press(id, device, what);
        }
        if let Some(rest) = id.strip_prefix("account.sessions.") {
            let (session, what) = rest.split_once('.').ok_or("unknown session control")?;
            let session = Uuid::parse_str(session).map_err(|e| e.to_string())?;
            return match what {
                "resume" => self.account_resume(session),
                "end" => {
                    self.open_dialog(id, DialogState::EndSession(session));
                    Ok(())
                }
                _ => Err(format!("unknown session control {what}")),
            };
        }
        if let Some(name) = id.strip_prefix("account.overlay.") {
            return self.overlay_press(name);
        }
        if let Some(name) = id.strip_prefix(account::APPEARANCE_TEXT) {
            if self.couch.on() {
                return Err("Couch mode keeps the TV's text size".into());
            }
            let size = account::TextSize::from_name(name).ok_or("unknown text size")?;
            self.account.text_size = size;
            self.save_local_prefs();
            return Ok(());
        }
        if let Some(name) = id.strip_prefix("account.appearance.theme.") {
            let choice = ThemeChoice::from_name(name).ok_or("unknown theme")?;
            self.account.theme = choice;
            self.save_local_prefs();
            return Ok(());
        }
        if let Some(press) = account::described::parse_press(id) {
            return self.described_press(id, press);
        }
        if let Some(name) = id.strip_prefix("account.streaming.steam.") {
            let value = match name {
                "show" => SteamDialogs::Show,
                "dismiss-safe" => SteamDialogs::DismissSafe,
                _ => return Err("unknown Steam dialogs".into()),
            };
            return self.save_steam(value);
        }
        match id {
            account::CONFIRM_CANCEL | account::RENAME_CANCEL | account::PICK_CANCEL => {
                self.close_account_dialog();
                Ok(())
            }
            account::CONFIRM_OK => self.confirm(),
            account::RENAME_SAVE => self.rename(),
            account::STREAMING_DEFAULT => {
                self.open_dialog(id, DialogState::Picker(PickerKind::DefaultProfile));
                Ok(())
            }
            account::STREAMING_SAVE => self.save_default(),
            account::AUDIO_OUTPUT => {
                self.open_dialog(id, DialogState::Picker(PickerKind::AudioOutput));
                Ok(())
            }
            account::AUDIO_MIC_SETTINGS => {
                self.open_mic_settings();
                Ok(())
            }
            account::INPUT_LAYOUT => {
                self.open_dialog(id, DialogState::Picker(PickerKind::KeyboardLayout));
                Ok(())
            }
            account::INPUT_VARIANT => {
                self.open_dialog(id, DialogState::Picker(PickerKind::KeyboardVariant));
                Ok(())
            }
            account::APPEARANCE_COUCH => {
                self.toggle_couch();
                Ok(())
            }
            account::STREAMING_FULLSCREEN => {
                self.toggle_launch_fullscreen();
                Ok(())
            }
            account::STREAMING_TCP_RELAYS => {
                self.toggle_tcp_relays();
                Ok(())
            }
            account::INPUT_SWAP_AB => {
                self.ui_pad.swap_ab = !self.ui_pad.swap_ab;
                self.save_local_prefs();
                Ok(())
            }
            account::PASSWORD_SUBMIT => self.change_password(),
            account::STORAGE_EXPORT => self.ask_launcher_export(),
            _ => Err(format!("unknown Account element \"{id}\"")),
        }
    }

    /// A section row: select it and enter its card (its first control), else stay on the row.
    fn select_section(&mut self, section: Section) -> Result<(), String> {
        // Another section: the password form is left, and nothing typed into it stays.
        if self.account.section != section {
            self.account.password.clear();
            self.end_password_form();
        }
        self.account.section = section;
        // On a compact width the row opens its card (elsewhere the card is already beside it).
        self.account.drilled = true;
        self.account.dialog = None;
        let target = self
            .account_shown()
            .and_then(|page| page.first_control())
            .unwrap_or_else(|| section.id());
        self.want_focus = Some(FocusTarget::Element(target));
        Ok(())
    }

    fn open_dialog(&mut self, opener: &str, dialog: DialogState) {
        self.account.opener = Some(opener.to_owned());
        self.account.dialog = Some(dialog);
        if let Some(focus) = self
            .account_shown()
            .and_then(|page| page.dialog.map(|dialog| dialog.focus))
        {
            self.want_focus = Some(FocusTarget::Element(focus));
        }
    }

    /// Close the dialog over the page (Cancel, Escape, B): focus goes back where it was opened
    /// from. Whether one was open.
    pub(super) fn close_account_dialog(&mut self) -> bool {
        if self.account.dialog.take().is_none() {
            return false;
        }
        self.focus_opener();
        true
    }

    fn focus_opener(&mut self) {
        let opener = self.account.opener.take();
        let present = |id: &str| {
            self.account_shown()
                .is_some_and(|page| page.card_ids().iter().any(|own| own == id))
        };
        let target = match opener {
            Some(id) if present(&id) => id,
            _ => self
                .account_shown()
                .and_then(|page| page.first_control())
                .unwrap_or_else(|| self.account.section.id()),
        };
        self.want_focus = Some(FocusTarget::Element(target));
    }

    /// A row of the open picker.
    fn pick(&mut self, index: usize) -> Result<(), String> {
        let Some(DialogState::Picker(kind)) = self.account.dialog.clone() else {
            return Err("no list is open".into());
        };
        let runtime = self.runtime().ok_or("no runtime")?;
        let state = runtime.snapshot().state;
        let page_input = self.account_input_for_picker(&state);
        let rows = picker_rows(kind, &page_input);
        let (value, label) = rows.rows.get(index).cloned().ok_or("no such row")?;
        drop(page_input);
        self.account.dialog = None;
        let result = match kind {
            PickerKind::DefaultProfile => {
                self.account.stream_pick = Some(value);
                Ok(())
            }
            PickerKind::KeyboardLayout => {
                let ok = match &value {
                    Some(_) => format!("Saved. Your next launch uses {label}."),
                    None => "Saved. Your next launch uses the install's keyboard.".to_owned(),
                };
                self.save_region(
                    Section::Input,
                    RegionInputPatch {
                        keyboard: Some(update(keyboard_for(value))),
                        ..RegionInputPatch::default()
                    },
                    ok,
                )
            }
            PickerKind::AudioOutput => self.choose_output(value.as_deref()),
            PickerKind::Described(binding) => {
                let descriptor = account::described::effective(state.account.described_settings());
                let field = descriptor
                    .field(binding)
                    .ok_or("that setting is not described")?;
                let section = account::described::section_of(&descriptor, binding);
                let update = match value {
                    Some(value) => FieldUpdate::Set(SettingValue::Text(value)),
                    None => FieldUpdate::Clear,
                };
                let patch = field.edit(update).map_err(|e| e.to_string())?;
                self.save_region(section, patch, SAVED.into())
            }
            PickerKind::KeyboardVariant => {
                let layout = self
                    .shown_region()
                    .and_then(|r| r.input.keyboard.map(|k| k.layout))
                    .ok_or("pick a layout first")?;
                self.save_region(
                    Section::Input,
                    RegionInputPatch {
                        keyboard: Some(FieldUpdate::Set(
                            quasar_client_core::player::KeyboardLayout {
                                layout,
                                variant: value.unwrap_or_default(),
                            },
                        )),
                        ..RegionInputPatch::default()
                    },
                    format!("Saved. Your next launch uses {label}."),
                )
            }
        };
        self.focus_opener();
        result
    }

    /// What Account › Audio shows (U12): macOS's permission now and the output list.
    fn audio_input(&self) -> account::AudioInput {
        account::AudioInput {
            can_capture: self.audio_platform().can_capture(),
            picks_output: self.audio_platform().picks_output(),
            permission: self.audio_platform().mic_permission(),
            rows: self.output_rows(),
            note: self.output_note(),
        }
    }

    /// Account › Audio is on screen (its devices are kept fresh while it is).
    pub(super) fn audio_section_shown(&self) -> bool {
        self.route() == super::nav::Route::Account && self.account.section == Section::Audio
    }

    /// The input a picker reads its rows from (the same as the page's).
    fn account_input_for_picker<'a>(&'a self, state: &'a PlayerState) -> AccountInput<'a> {
        AccountInput {
            account: &state.account,
            profiles: &state.profiles,
            library: &state.library,
            sessions: Vec::new(),
            ui: &self.account,
            hud: self.hud_prefs(state),
            hud_notice: None,
            swap_ab: self.ui_pad.swap_ab,
            launch_fullscreen: self.launch_fullscreen,
            tcp_relays: self.tcp_relays_setting(),
            form: self.form(),
            couch: self.couch.on(),
            home_couch: self.home_enters_couch(),
            now_ms: self.clock.unix_ms(),
            stream_live: false,
            can_resume: false,
            email: String::new(),
            audio: self.audio_input(),
        }
    }

    /// A press on a described control (#17): a switch, step, or text Save saves through the typed
    /// Region and Input update; a list opens its picker. Uses core's static default descriptor when
    /// the server serves none.
    fn described_press(&mut self, id: &str, press: Press) -> Result<(), String> {
        let binding = match press {
            Press::Main(b)
            | Press::Down(b)
            | Press::Up(b)
            | Press::Option(b, _)
            | Press::Save(b) => b,
        };
        if matches!(press, Press::Save(_)) {
            return self.save_described_text(binding);
        }
        let runtime = self.runtime().ok_or("no runtime")?;
        let state = runtime.snapshot().state;
        let descriptor = account::described::effective(state.account.described_settings());
        let field = descriptor
            .field(binding)
            .ok_or("that setting is not described")?
            .clone();
        let section = account::described::section_of(&descriptor, binding);
        if field.read_only {
            return Err(format!("{} is read-only", field.label));
        }
        let shown = self.shown_region().ok_or("settings not loaded")?;
        match account::described::press_update(&field, press, &shown)? {
            None if matches!(field.kind, FieldKind::Text { .. }) => {
                self.want_focus = Some(FocusTarget::Element(id.to_owned()));
                Ok(())
            }
            None => {
                self.open_dialog(id, DialogState::Picker(PickerKind::Described(binding)));
                Ok(())
            }
            Some(update) => {
                let patch = field.edit(update).map_err(|e| e.to_string())?;
                self.save_region(section, patch, SAVED.into())
            }
        }
    }

    /// What a described `text` field holds now: its unsaved draft, else its shown saved value.
    pub(super) fn described_text(&self, binding: SettingBinding) -> String {
        if let Some(draft) = self.account.text_draft(binding) {
            return draft.value.clone();
        }
        let Some(shown) = self.shown_region() else {
            return String::new();
        };
        binding
            .read(&shown)
            .saved
            .and_then(|v| v.as_text().map(str::to_owned))
            .unwrap_or_default()
    }

    /// The Account section hosting the described field `binding`.
    pub(super) fn described_section(&self, binding: SettingBinding) -> Section {
        let Some(runtime) = self.runtime() else {
            return self.account.section;
        };
        let state = runtime.snapshot().state;
        let descriptor = account::described::effective(state.account.described_settings());
        account::described::section_of(&descriptor, binding)
    }

    /// Validate a described `text` field's draft against its descriptor constraints and save
    /// through the typed Region and Input update (or show the constraint error without sending).
    ///
    /// Submitting an empty string sends [`FieldUpdate::Clear`] (JSON `null`) so the field unsets
    /// back to the install default rather than persisting `""`; submitting empty when no value is
    /// saved is a no-op.
    pub(super) fn save_described_text(&mut self, binding: SettingBinding) -> Result<(), String> {
        let runtime = self.runtime().ok_or("no runtime")?;
        let state = runtime.snapshot().state;
        let descriptor = account::described::effective(state.account.described_settings());
        let field = descriptor
            .field(binding)
            .ok_or("that setting is not described")?
            .clone();
        if !matches!(field.kind, FieldKind::Text { .. }) {
            return Err(format!("{} is not a text setting", field.label));
        }
        if field.read_only {
            return Err(format!("{} is read-only", field.label));
        }
        let section = account::described::section_of(&descriptor, binding);
        let shown = self.shown_region().ok_or("settings not loaded")?;
        let bound = field.read(&shown);
        let saved = bound.saved.as_ref().and_then(SettingValue::as_text);
        let text = match self.account.text_draft(binding) {
            Some(draft) => draft.value.clone(),
            None => saved.unwrap_or("").to_owned(),
        };
        let update = if text.is_empty() {
            if saved.is_none() {
                self.account.clear_text_draft(binding);
                return Ok(());
            }
            FieldUpdate::Clear
        } else {
            if saved == Some(text.as_str()) {
                self.account.clear_text_draft(binding);
                return Ok(());
            }
            FieldUpdate::Set(SettingValue::Text(text.clone()))
        };
        let patch = match field.edit(update) {
            Ok(patch) => patch,
            Err(error) => {
                let message = described_text_error(&field.kind, error);
                self.account.set_text_draft(binding, text, Some(message));
                return Ok(());
            }
        };
        if self.account.unanswered(Section::Region) || self.account.unanswered(Section::Input) {
            return Err("a save is still out".into());
        }
        self.account.clear_text_draft(binding);
        self.save_region(section, patch, SAVED.into())
    }

    fn described_text_changed(&mut self, binding: SettingBinding, text: &str) {
        let Some(runtime) = self.runtime() else {
            return;
        };
        let state = runtime.snapshot().state;
        let descriptor = account::described::effective(state.account.described_settings());
        let Some(field) = descriptor.field(binding) else {
            return;
        };
        if field.read_only || !matches!(field.kind, FieldKind::Text { .. }) {
            return;
        }
        let saved = self
            .shown_region()
            .and_then(|r| field.read(&r).saved)
            .and_then(|v| v.as_text().map(str::to_owned));
        if text == saved.as_deref().unwrap_or("") {
            self.account.clear_text_draft(binding);
        } else {
            self.account.set_text_draft(binding, text.to_owned(), None);
        }
    }

    /// Region and input as the page shows them now.
    fn shown_region(&self) -> Option<quasar_client_core::player::RegionInput> {
        let runtime = self.runtime()?;
        let state = runtime.snapshot().state;
        self.account_input_for_picker(&state).region()
    }

    fn device_press(&mut self, id: &str, device: Uuid, what: &str) -> Result<(), String> {
        match what {
            "rename" => {
                let draft = self.shown_device_name(device).unwrap_or_default();
                self.open_dialog(id, DialogState::Rename { device, draft });
                Ok(())
            }
            "revoke" => {
                // Core never revokes the device in use: on this device it is the sign-out.
                let current = self.runtime().is_some_and(|runtime| {
                    runtime
                        .snapshot()
                        .state
                        .account
                        .devices
                        .value
                        .as_ref()
                        .and_then(|list| list.iter().find(|d| d.id == device))
                        .is_some_and(|d| d.current)
                });
                let dialog = if current {
                    DialogState::SignOutHere
                } else {
                    DialogState::Revoke(device)
                };
                self.open_dialog(id, dialog);
                Ok(())
            }
            "sign-out" => {
                self.open_dialog(id, DialogState::SignOutHere);
                Ok(())
            }
            "trusted" => {
                let runtime = self.runtime().ok_or("no runtime")?;
                let state = runtime.snapshot().state;
                let now = state
                    .account
                    .devices
                    .value
                    .as_ref()
                    .and_then(|list| list.iter().find(|d| d.id == device))
                    .map(|d| d.trusted)
                    .ok_or("no such device")?;
                let shown = self
                    .account
                    .pending
                    .iter()
                    .rev()
                    .find_map(|p| match p.shown {
                        Shown::Trusted(id, on) if id == device => Some(on),
                        _ => None,
                    })
                    .unwrap_or(now);
                let trusted = !shown;
                self.save(
                    Section::Devices,
                    Shown::Trusted(device, trusted),
                    String::new(),
                    "Could not update device.".into(),
                    move |player| {
                        player.dispatch(PlayerAction::Account(AccountAction::SetDeviceTrusted {
                            device_id: device,
                            trusted,
                        }));
                        let account = player.account();
                        outcome(account.devices.status, account.devices.failure, false)
                    },
                );
                Ok(())
            }
            _ => Err(format!("unknown device control {what}")),
        }
    }

    /// A dialog's confirm button: revoke the device, sign out of this Mac, or end the session.
    fn confirm(&mut self) -> Result<(), String> {
        match self.account.dialog.take() {
            Some(DialogState::SignOutHere) => {
                // The ordinary sign-out: the token revoked, this Mac's sign-in forgotten. The
                // device record stays (the web client deletes it first; core cannot).
                self.account.opener = None;
                self.sign_out();
                Ok(())
            }
            Some(DialogState::Revoke(device)) => {
                self.account.opener = None;
                self.account.revoking = Some(device);
                self.want_focus = Some(FocusTarget::Element(Section::Devices.id()));
                self.on_account_worker(move |player| {
                    player.dispatch(PlayerAction::Account(AccountAction::RevokeDevice {
                        device_id: device,
                    }));
                    let account = player.account();
                    let error = (account.devices.status == AccountStatus::Failed).then(|| {
                        account
                            .devices
                            .failure
                            .map_or_else(String::new, |problem| problem.message)
                    });
                    AccountAnswer::Revoked { device, error }
                });
                Ok(())
            }
            Some(DialogState::EndSession(session)) => {
                self.account.opener = None;
                if !self.account.ending.contains(&session) {
                    self.account.ending.push(session);
                }
                self.want_focus = Some(FocusTarget::Element(Section::Sessions.id()));
                self.on_account_worker(move |player| {
                    let before = player.account().session_history.failure;
                    player.dispatch(PlayerAction::Account(AccountAction::EndSession {
                        session_id: session,
                    }));
                    let after = player.account().session_history;
                    let error = (after.status == AccountStatus::Failed && after.failure != before)
                        .then(|| after.failure.map_or_else(String::new, |p| p.message));
                    AccountAnswer::Ended { session, error }
                });
                Ok(())
            }
            other => {
                self.account.dialog = other;
                Err("nothing to confirm".into())
            }
        }
    }

    /// The name the page shows for `device`; `None` for a device that is not listed.
    fn shown_device_name(&self, device: Uuid) -> Option<String> {
        let account = self.runtime()?.snapshot().state.account.clone();
        let listed = account
            .devices
            .value?
            .into_iter()
            .find(|d| d.id == device)?;
        Some(self.account.device_name(&listed))
    }

    /// The rename dialog's Save. The name that is shown already is not sent: it is the device's, or
    /// on its way. One that the server refused is shown too, and is sent again.
    pub(super) fn rename(&mut self) -> Result<(), String> {
        let Some(DialogState::Rename { device, draft }) = self.account.dialog.clone() else {
            return Err("no rename is open".into());
        };
        let name = draft.trim().to_owned();
        if name.is_empty() {
            return Err("a device name cannot be empty".into());
        }
        let shown = self.shown_device_name(device);
        let unchanged =
            shown.is_some_and(|shown| shown.trim() == name) && !self.account.rename_refused(device);
        self.account.dialog = None;
        self.focus_opener();
        if unchanged {
            return Ok(());
        }
        let sent = name.clone();
        self.save(
            Section::Devices,
            Shown::Name(device, name),
            "Device renamed.".into(),
            "Could not rename device.".into(),
            move |player| {
                player.dispatch(PlayerAction::Account(AccountAction::RenameDevice {
                    device_id: device,
                    name: sent.clone(),
                }));
                let account = player.account();
                outcome(account.devices.status, account.devices.failure, false)
            },
        );
        Ok(())
    }

    fn account_resume(&mut self, session: Uuid) -> Result<(), String> {
        let runtime = self.runtime().ok_or("no runtime")?;
        let app_id = runtime
            .snapshot()
            .state
            .resumable_sessions
            .iter()
            .find(|record| record.id == session)
            .map(|record| record.app_id)
            .ok_or("that session is not live")?;
        self.resume_session(session, app_id)
    }

    fn overlay_press(&mut self, name: &str) -> Result<(), String> {
        let runtime = self.runtime().ok_or("no runtime")?;
        let state = runtime.snapshot().state;
        let prefs = self.hud_prefs(&state);
        let next = if let Some(preset) = name.strip_prefix("preset.") {
            let preset = Preset::NAMED
                .into_iter()
                .find(|p| p.name() == preset)
                .ok_or("Custom cannot be picked")?;
            prefs.with_preset(preset)
        } else if let Some(item) = name.strip_prefix("item.") {
            account::toggle_item(prefs, item).ok_or("unknown overlay item")?
        } else if let Some(dock) = name.strip_prefix("dock.") {
            let dock = Dock::ALL
                .into_iter()
                .find(|d| d.name() == dock)
                .ok_or("unknown position")?;
            super::hud::HudPrefs { dock, ..prefs }
        } else if let Some(mode) = name.strip_prefix("autohide.") {
            let auto_hide = AutoHide::ALL
                .into_iter()
                .find(|m| m.name() == mode)
                .ok_or("unknown auto-hide")?;
            super::hud::HudPrefs { auto_hide, ..prefs }
        } else {
            return Err(format!("unknown overlay control {name}"));
        };
        if next != prefs {
            self.hud_set_prefs(next);
        }
        Ok(())
    }

    // --- fields ------------------------------------------------------------------------------

    /// A field of the page changed (the password fields, the rename field, described `text`
    /// settings).
    pub fn account_field_changed(&mut self, id: &str, text: &str) {
        let draft = &mut self.account.password;
        match id {
            account::PASSWORD_CURRENT => PasswordDraft::set(&mut draft.current, text),
            account::PASSWORD_NEW => PasswordDraft::set(&mut draft.new, text),
            account::PASSWORD_CONFIRM => PasswordDraft::set(&mut draft.confirm, text),
            account::RENAME_FIELD => {
                if let Some(DialogState::Rename { draft, .. }) = &mut self.account.dialog {
                    *draft = text.to_owned();
                }
                return;
            }
            other => {
                if let Some(Press::Main(binding)) = account::described::parse_press(other) {
                    self.described_text_changed(binding, text);
                }
                return;
            }
        }
        draft.error = None;
    }

    // --- saves -------------------------------------------------------------------------------

    /// Show `shown` at once and run `job` on the worker; its answer is
    /// [`AppModel::account_saved`].
    fn save(
        &mut self,
        section: Section,
        shown: Shown,
        ok_text: String,
        fail_text: String,
        job: impl Fn(&mut dyn crate::runtime::WorkerPlayer) -> Answer + Send + Sync + 'static,
    ) {
        let job = SaveJob {
            run: Arc::new(job),
            base: Arc::default(),
        };
        self.send_save(section, shown, ok_text, fail_text, job, false);
    }

    /// [`Self::save`] with its job kept (a Retry sends it again).
    fn send_save(
        &mut self,
        section: Section,
        shown: Shown,
        ok_text: String,
        fail_text: String,
        job: SaveJob,
        retry: bool,
    ) {
        self.account.seq += 1;
        let seq = self.account.seq;
        self.account.notices.retain(|n| n.section != section);
        // A new change in the section: an earlier refused attempt there gives way.
        self.drop_failed(Some(section));
        let change = shown.clone();
        self.account.pending.push(Pending {
            seq,
            section,
            shown,
            ok_text,
            fail_text,
            answered_at: None,
            failed: None,
        });
        self.account.jobs.push((seq, job.clone()));
        self.on_account_worker(move |player| {
            // The first time, note what the change is made on. A Retry reads that again before it
            // sends anything: changed since (on another device), the old choice is not sent over it.
            if retry {
                if job.base.get().is_some_and(|base| !base(player)) {
                    return AccountAnswer::Saved {
                        seq,
                        ok: false,
                        message: None,
                        cause: None,
                        retry: false,
                        stale: true,
                        parked_stopped: false,
                    };
                }
            } else if let Some(base) = base_check(&change, player.account()) {
                let _ = job.base.set(base);
            }
            let answer = (job.run)(player);
            AccountAnswer::Saved {
                seq,
                ok: answer.ok,
                message: answer.message,
                cause: answer.cause,
                retry: answer.retry,
                stale: false,
                parked_stopped: answer.parked_stopped,
            }
        });
    }

    /// Forget the refused saves of `section` (every section's for `None`): their attempted
    /// choices give way to core's values.
    fn drop_failed(&mut self, section: Option<Section>) {
        let gone = |p: &Pending| p.failed.is_some() && section.is_none_or(|s| s == p.section);
        let seqs: Vec<u64> = self
            .account
            .pending
            .iter()
            .filter(|p| gone(p))
            .map(|p| p.seq)
            .collect();
        self.account.pending.retain(|p| !gone(p));
        self.account.jobs.retain(|(seq, _)| !seqs.contains(seq));
        if section.is_none_or(|s| self.account.details == Some(s)) {
            self.account.details = None;
        }
    }

    /// The save at `index` was answered: earlier ones that it replaces and that were refused give way
    /// to it. After an accepted one the page would show the last of them again, once this one is
    /// core's; after a refused one Retry would send them too, and could end on an earlier choice.
    fn drop_refused_before(&mut self, index: usize) {
        let account = &mut self.account;
        let answered = account.pending[index].clone();
        account.pending.retain(|p| {
            !(p.failed.is_some() && p.seq < answered.seq && answered.shown.replaces(&p.shown))
        });
        let pending = &account.pending;
        account
            .jobs
            .retain(|(seq, _)| pending.iter().any(|p| p.seq == *seq));
    }

    /// Retry: send the refused saves of `section` again, oldest first, each as it was.
    fn retry_saves(&mut self, section: Section) -> Result<(), String> {
        // One at a time: a second press while the first is out sends nothing.
        if self.account.unanswered(section) {
            return Err("a save is still out".into());
        }
        let again: Vec<(Pending, SaveJob)> = self
            .account
            .failed(section)
            .filter(|p| p.failed.as_ref().is_some_and(|f| f.retry))
            .filter_map(|p| {
                let job = self
                    .account
                    .jobs
                    .iter()
                    .find(|(seq, _)| *seq == p.seq)
                    .map(|(_, job)| job.clone())?;
                Some((p.clone(), job))
            })
            .collect();
        if again.is_empty() {
            return Err("no refused save to retry".into());
        }
        for (pending, job) in again {
            self.send_save(
                pending.section,
                pending.shown,
                pending.ok_text,
                pending.fail_text,
                job,
                true,
            );
        }
        // Retry gives way to "Saving…": focus to the section's row, which stays.
        self.want_focus = Some(FocusTarget::Element(section.id()));
        Ok(())
    }

    /// One region-and-input change: one at a time per section (as the web client), shown at
    /// once.
    fn save_region(
        &mut self,
        section: Section,
        patch: RegionInputPatch,
        ok_text: String,
    ) -> Result<(), String> {
        if self.account.unanswered(Section::Region) || self.account.unanswered(Section::Input) {
            return Err("a save is still out".into());
        }
        let fail = match section {
            Section::Region => "Could not save your region settings.",
            _ => "Could not save your input settings.",
        };
        let sent = patch.clone();
        self.save(
            section,
            Shown::Region(patch),
            ok_text,
            fail.into(),
            move |player| {
                if player.account().region_input.value.is_none() {
                    player.dispatch(PlayerAction::Account(AccountAction::LoadRegionInput));
                }
                player.dispatch(PlayerAction::Account(AccountAction::UpdateRegionInput(
                    sent.clone(),
                )));
                let account = player.account();
                let parked = account
                    .region_input
                    .value
                    .as_ref()
                    .is_some_and(|value| value.parked_session_stopped);
                outcome(
                    account.region_input.status,
                    account.region_input.failure,
                    parked,
                )
            },
        );
        Ok(())
    }

    /// Save stream default: the picked default profile (`PATCH /v1/me/profile-preferences`).
    fn save_default(&mut self) -> Result<(), String> {
        let runtime = self.runtime().ok_or("no runtime")?;
        let state = runtime.snapshot().state;
        let wanted = match self.account.stream_pick.take() {
            Some(pick) => pick,
            None => state
                .account
                .profile_preferences
                .value
                .as_ref()
                .and_then(|p| p.default_profile_id.clone()),
        };
        let update = match &wanted {
            Some(id) => FieldUpdate::Set(id.clone()),
            None => FieldUpdate::Clear,
        };
        self.save(
            Section::Streaming,
            Shown::Default(wanted),
            "Stream default saved.".into(),
            "Could not save stream preference.".into(),
            move |player| {
                player.dispatch(PlayerAction::Account(
                    AccountAction::UpdateProfilePreferences(ProfilePreferencesPatch {
                        default_profile_id: Some(update.clone()),
                        steam_dialogs: None,
                    }),
                ));
                let account = player.account();
                outcome(
                    account.profile_preferences.status,
                    account.profile_preferences.failure,
                    false,
                )
            },
        );
        Ok(())
    }

    fn save_steam(&mut self, value: SteamDialogs) -> Result<(), String> {
        if self.account.pending.iter().any(|p| {
            matches!(p.shown, Shown::Steam(_)) && p.answered_at.is_none() && p.failed.is_none()
        }) {
            return Err("a save is still out".into());
        }
        let sent = value.clone();
        self.save(
            Section::Streaming,
            Shown::Steam(value),
            "Saved. It applies at the next Steam start.".into(),
            "Could not save the Steam dialogs setting.".into(),
            move |player| {
                player.dispatch(PlayerAction::Account(
                    AccountAction::UpdateProfilePreferences(ProfilePreferencesPatch {
                        default_profile_id: None,
                        steam_dialogs: Some(sent.clone()),
                    }),
                ));
                let account = player.account();
                outcome(
                    account.profile_preferences.status,
                    account.profile_preferences.failure,
                    false,
                )
            },
        );
        Ok(())
    }

    /// The worker answered a save: an accepted one keeps showing until the next publish, a
    /// refused one goes at once (core's value is back) and the section says so.
    fn account_saved(
        &mut self,
        seq: u64,
        ok: bool,
        message: Option<String>,
        cause: Option<String>,
        retry: bool,
        parked_stopped: bool,
    ) {
        let publishes = self
            .runtime()
            .map_or(0, |runtime| runtime.snapshot().publishes);
        let Some(index) = self.account.pending.iter().position(|p| p.seq == seq) else {
            return;
        };
        let section = self.account.pending[index].section;
        if ok {
            self.account.jobs.retain(|(job, _)| *job != seq);
            let pending = &mut self.account.pending[index];
            pending.answered_at = Some(publishes);
            let mut text = pending.ok_text.clone();
            if parked_stopped && matches!(section, Section::Region | Section::Input) {
                text.push_str(IDLE_STEAM_CLOSED);
            }
            if !text.is_empty() {
                self.account.say(section, Tone::Ok, text);
            }
        } else {
            // The attempted choice stays shown, with Retry and the server's words under
            // Details (§6: no raw code as the line itself).
            let details = message
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_else(|| "The server gave no reason.".to_owned());
            self.account.pending[index].failed = Some(account::SaveFailure {
                cause: cause.unwrap_or_else(|| REFUSED.to_owned()),
                details,
                retry,
            });
            self.account.notices.retain(|n| n.section != section);
        }
        self.drop_refused_before(index);
    }

    /// A Retry found the server's value changed since the attempt: the attempt gives way to
    /// the current value (core read it), and the section says why nothing was sent.
    fn account_stale(&mut self, seq: u64) {
        let Some(index) = self.account.pending.iter().position(|p| p.seq == seq) else {
            return;
        };
        let pending = self.account.pending.remove(index);
        self.account.jobs.retain(|(job, _)| *job != seq);
        self.account
            .say(pending.section, Tone::Warn, CHANGED_ELSEWHERE);
    }

    /// A publish arrived: answered saves give way to core's value.
    pub(super) fn follow_account(&mut self, publishes: u64) {
        self.account
            .pending
            .retain(|p| p.answered_at.is_none_or(|at| at >= publishes));
    }

    fn account_revoked(&mut self, device: Uuid, error: Option<String>) {
        if self.account.revoking == Some(device) {
            self.account.revoking = None;
        }
        match error {
            None => self
                .account
                .say(Section::Devices, Tone::Ok, "Device revoked."),
            Some(message) => self.account.say(
                Section::Devices,
                Tone::Error,
                format!("Could not revoke device. {message}")
                    .trim()
                    .to_owned(),
            ),
        }
    }

    fn account_ended(&mut self, session: Uuid, error: Option<String>) {
        self.account.ending.retain(|id| *id != session);
        match error {
            None => {
                self.note_ended(session);
                self.account
                    .say(Section::Sessions, Tone::Ok, "Session ended.");
                self.discover_sessions();
            }
            Some(message) => self.account.say(
                Section::Sessions,
                Tone::Error,
                format!("Could not end session. {message}")
                    .trim()
                    .to_owned(),
            ),
        }
    }

    // --- the password ------------------------------------------------------------------------

    /// Update password: checked here first, then `POST /v1/me/password`.
    fn change_password(&mut self) -> Result<(), String> {
        let draft = &mut self.account.password;
        if draft.busy.is_some() {
            return Err("a change is already out".into());
        }
        if let Some(problem) = account::password_problem(&draft.current, &draft.new, &draft.confirm)
        {
            draft.error = Some(problem.to_owned());
            return Ok(());
        }
        draft.error = None;
        self.account.seq += 1;
        let seq = self.account.seq;
        let draft = &mut self.account.password;
        draft.busy = Some(seq);
        let change = PasswordChange::new(draft.current.to_string(), draft.new.to_string());
        // What is sent is the form as it was typed: the on-screen keyboard's copy goes now.
        self.end_password_form();
        self.on_account_worker(move |player| {
            player.dispatch(PlayerAction::Account(AccountAction::ChangePassword(change)));
            let outcome = match player.account().password_change {
                PasswordChangeState::Changed => PasswordOutcome::Changed,
                PasswordChangeState::Failed { reason, problem } => {
                    PasswordOutcome::Refused(password_words(reason, &problem))
                }
                PasswordChangeState::Idle | PasswordChangeState::Changing => {
                    PasswordOutcome::Refused(PASSWORD_FAILED.to_owned())
                }
            };
            AccountAnswer::Password { seq, outcome }
        });
        Ok(())
    }

    /// Account's password form ends (a change is sent, its answer is in, its section, its
    /// card or the page is left, or the page is no longer the one on screen): the on-screen
    /// keyboard goes with the form, and the fields' own edits end (`AppModel::form_ends`).
    pub(super) fn end_password_form(&mut self) {
        self.keyboard_drop_on(&[
            account::PASSWORD_CURRENT,
            account::PASSWORD_NEW,
            account::PASSWORD_CONFIRM,
        ]);
        self.form_ends = self.form_ends.wrapping_add(1);
    }

    fn account_password(&mut self, seq: u64, outcome: PasswordOutcome) {
        let draft = &mut self.account.password;
        if draft.busy != Some(seq) {
            return;
        }
        draft.busy = None;
        // What was typed goes as soon as the answer is in, whichever it is.
        draft.clear();
        self.end_password_form();
        match outcome {
            PasswordOutcome::Changed => {
                // Every token is revoked: this Mac's sign-in is forgotten too.
                self.sign_out();
                self.notes.say(account::PASSWORD_DONE);
            }
            PasswordOutcome::Refused(words) => {
                self.account.password.error = Some(words);
                self.want_focus = Some(FocusTarget::Element(account::PASSWORD_CURRENT.to_owned()));
            }
        }
    }
}

/// What a worker job read back after a save.
pub(super) struct Answer {
    ok: bool,
    message: Option<String>,
    cause: Option<String>,
    retry: bool,
    parked_stopped: bool,
}

/// A save's worker job, kept until its answer is in: a Retry sends the same job again.
#[derive(Clone)]
pub struct SaveJob {
    run: Arc<SaveFn>,
    /// A Retry's check that the server's value is still the one the change was made on
    /// ([`base_check`]): set on the worker when the change is first sent, unless nothing was loaded.
    base: Arc<OnceLock<Arc<BaseFn>>>,
}

/// What a Retry checks on the worker before it sends anything again.
type BaseFn = dyn Fn(&mut dyn crate::runtime::WorkerPlayer) -> bool + Send + Sync;

/// A Retry's check for `shown`: what it changes, read from the server again, is still as in
/// `account`, which is what core has when the change is first sent. The worker sends changes in
/// order, so the person's own earlier ones that were accepted are in it. `None` when there is no
/// value to compare (nothing loaded yet).
fn base_check(shown: &Shown, account: AccountState) -> Option<Arc<BaseFn>> {
    match shown {
        Shown::Region(_) => {
            let base = account.region_input.value?;
            Some(Arc::new(
                move |player: &mut dyn crate::runtime::WorkerPlayer| {
                    player.dispatch(PlayerAction::Account(AccountAction::LoadRegionInput));
                    player.account().region_input.value.as_ref() == Some(&base)
                },
            ))
        }
        Shown::Default(_) | Shown::Steam(_) => {
            let base = account.profile_preferences.value?;
            Some(Arc::new(
                move |player: &mut dyn crate::runtime::WorkerPlayer| {
                    player.dispatch(PlayerAction::Account(AccountAction::LoadProfilePreferences));
                    player.account().profile_preferences.value.as_ref() == Some(&base)
                },
            ))
        }
        Shown::Trusted(device, _) => device_check(*device, account, |d| d.trusted),
        Shown::Name(device, _) => device_check(*device, account, |d| d.name.clone()),
    }
}

/// [`base_check`] for one thing of one device: nothing else of the device is compared, which the
/// person may have changed too, here or elsewhere.
fn device_check<T: PartialEq + Send + Sync + 'static>(
    device: Uuid,
    account: AccountState,
    thing: fn(&DeviceRecord) -> T,
) -> Option<Arc<BaseFn>> {
    let read = move |account: AccountState| {
        let devices = account.devices.value?;
        devices.iter().find(|d| d.id == device).map(thing)
    };
    let base = read(account)?;
    Some(Arc::new(
        move |player: &mut dyn crate::runtime::WorkerPlayer| {
            player.dispatch(PlayerAction::Account(AccountAction::LoadDevices));
            read(player.account()).as_ref() == Some(&base)
        },
    ))
}

/// What a Retry says when the server's value changed since the attempt.
pub const CHANGED_ELSEWHERE: &str =
    "This changed since your choice, so it was not sent again. Showing the current value.";

/// What a save's job runs on the worker.
type SaveFn = dyn Fn(&mut dyn crate::runtime::WorkerPlayer) -> Answer + Send + Sync;

impl std::fmt::Debug for SaveJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SaveJob")
    }
}

/// A refusal's cause when core typed nothing more specific.
const REFUSED: &str = "The server did not take the change.";

/// Whether a Retry can cure a refused save: not a dead sign-in, a server that takes it only over
/// HTTPS, or one that needs a newer client.
pub fn save_retryable(problem: &PlayerProblem) -> bool {
    !matches!(
        problem.kind,
        ProblemKind::Authentication | ProblemKind::HttpsRequired | ProblemKind::Compatibility
    )
}

/// A refused save's cause in plain words, from core's typed problem (its kind and whether it is
/// worth retrying), never the message's wording: the message goes under Details.
pub fn save_cause(problem: &PlayerProblem) -> String {
    match problem.kind {
        ProblemKind::Authentication => "Your sign-in has expired. Sign in again.".to_owned(),
        ProblemKind::HttpsRequired => "The server takes this only over HTTPS.".to_owned(),
        ProblemKind::Compatibility => "This server needs a newer Photon.".to_owned(),
        // Nothing to add to "Could not save …" but Retry (council round 2: the line said it
        // twice).
        _ if problem.retryable => String::new(),
        _ => REFUSED.to_owned(),
    }
}

fn outcome(
    status: AccountStatus,
    failure: Option<quasar_client_core::player::PlayerProblem>,
    parked_stopped: bool,
) -> Answer {
    let ok = status != AccountStatus::Failed;
    let failure = failure.filter(|_| !ok);
    Answer {
        ok,
        retry: failure.as_ref().is_some_and(save_retryable),
        cause: failure.as_ref().map(save_cause),
        message: failure.map(|p| p.message),
        parked_stopped,
    }
}

fn described_text_error(kind: &FieldKind, error: SettingsEditError) -> String {
    match (kind, error) {
        (
            FieldKind::Text {
                max_length: Some(max),
                ..
            },
            SettingsEditError::TooLong,
        ) => format!("Use at most {max} characters."),
        (_, SettingsEditError::PatternMismatch) => {
            "Value does not match the required format.".to_owned()
        }
        _ => error.to_string(),
    }
}

fn update<T>(value: Option<T>) -> FieldUpdate<T> {
    match value {
        Some(value) => FieldUpdate::Set(value),
        None => FieldUpdate::Clear,
    }
}

/// The web client's words for a refused change (`PasswordCard`), from what core typed about it:
/// its [`PasswordChangeFailure`] and the problem's kind and retryability, never the message's
/// wording.
///
/// - `401 invalid_credentials` (`CurrentPasswordRejected`): the current password is wrong.
/// - Plain HTTP (`HttpsRequired`: refused before sending, or `403 forbidden`): the server's own
///   words, which say how to reach it over HTTPS.
/// - `401 unauthorized` (`Rejected`, an authentication problem): the sign-in itself is dead.
/// - `426` (a compatibility problem): core's words, naming the version to update to.
/// - `400 validation_failed` (a control problem not worth retrying: the route's one such
///   refusal, `ControlPlane::change_password`; core keeps no status past the player, so this is
///   the narrowest typed signal): the new password is too weak.
/// - A transport failure, a `5xx`, a `429` (retryable): try again.
/// - Anything else core refused on its own (an invalid action): core's words.
pub fn password_words(reason: PasswordChangeFailure, problem: &PlayerProblem) -> String {
    let own_words = |fallback: &str| {
        if problem.message.trim().is_empty() {
            fallback.to_owned()
        } else {
            problem.message.clone()
        }
    };
    match reason {
        PasswordChangeFailure::CurrentPasswordRejected => account::PASSWORD_WRONG.to_owned(),
        PasswordChangeFailure::HttpsRequired => own_words(PASSWORD_HTTPS),
        PasswordChangeFailure::Rejected => match problem.kind {
            ProblemKind::Authentication => PASSWORD_SIGNED_OUT.to_owned(),
            ProblemKind::Compatibility => own_words(PASSWORD_FAILED),
            ProblemKind::Control if !problem.retryable => account::PASSWORD_WEAK.to_owned(),
            _ if problem.retryable => PASSWORD_RETRY.to_owned(),
            _ => own_words(PASSWORD_FAILED),
        },
    }
}

/// A password change refused for a reason with nothing more to say.
pub const PASSWORD_FAILED: &str = "Password change failed.";
/// A password change that may go through if tried again.
pub const PASSWORD_RETRY: &str = "Password change failed. Try again.";
/// A password change refused because the sign-in itself is no longer valid.
pub const PASSWORD_SIGNED_OUT: &str =
    "Your sign-in has expired. Sign in again, then change your password.";
/// A plain-HTTP refusal that came without the server's words.
pub const PASSWORD_HTTPS: &str =
    "This server accepts password changes only over HTTPS. Use an https:// address.";
