//! The Account page's fixtures (U10): every section over a made-up account, a refused password,
//! the two destructive confirmations with focus on Cancel, and the ring on a section row. A child
//! of `fixtures`; every name and key here is made up.

use quasar_client_core::player::{
    AccountResource, AccountState, AccountStatus, DescribedSettings, DeviceRecord, FieldKind,
    InputSettings, KeyboardLayout, LibraryState, MatchCursor, ProfilePreferences, ProfilesState,
    RecordLaunch, RegionInput, RegionInputField, RegionSettings, ServerSessionState, SessionRecord,
    SettingBinding, SettingsDescriptor, SettingsField, SettingsGroup, SettingsOption,
    SettingsPattern, StorageItem, StreamDescription, UiPreferences, UserProfile,
};
use uuid::Uuid;

use super::{
    fake_id, fake_items, fake_profiles, fixture, frame, Fixture, Focused, ACCOUNT, NOW_MS,
};
use crate::model::account::{self, account_page, AccountInput, AccountUi, DialogState, Section};
use crate::model::nav::Route;
use crate::screens::{Page, Screen};

const DAY_MS: i64 = 86_400_000;

fn ready<T>(value: T) -> AccountResource<T> {
    AccountResource {
        status: AccountStatus::Ready,
        value: Some(value),
        failure: None,
    }
}

fn device(n: u128, name: Option<&str>, current: bool, live: bool, seen_days: i64) -> DeviceRecord {
    DeviceRecord {
        id: Uuid::from_u128(0xD000 + n),
        name: name.map(str::to_owned),
        device_key: Some(format!("{n:02}c0ffee5eed{n:02}a1b2c3d4e5f6")),
        current,
        trusted: current,
        first_seen_at_unix_ms: NOW_MS - 120 * DAY_MS,
        last_seen_at_unix_ms: NOW_MS - seen_days * DAY_MS,
        active_session_id: live.then(|| Uuid::from_u128(0x5E55)),
    }
}

/// The made-up account: a profile, three devices (this Mac, one streaming now), region and input
/// settings with install defaults, stream preferences and storage.
pub fn fake_account_state() -> AccountState {
    AccountState {
        profile: ready(UserProfile {
            id: Uuid::from_u128(0xACC),
            email: ACCOUNT.to_owned(),
            username: "alex".to_owned(),
            role: "user".to_owned(),
            created_at_unix_ms: Some(NOW_MS - 400 * DAY_MS),
        }),
        devices: ready(vec![
            device(1, Some("This Mac (made up)"), true, false, 0),
            device(2, Some("Living-room PC"), false, true, 0),
            device(3, None, false, false, 9),
        ]),
        ui_preferences: ready(UiPreferences::default()),
        region_input: ready(RegionInput {
            region: RegionSettings {
                timezone: Some("Europe/London".into()),
                language: None,
                region_format: None,
            },
            input: InputSettings {
                keyboard: Some(KeyboardLayout {
                    layout: "gb".into(),
                    variant: String::new(),
                }),
                match_cursor: Some(MatchCursor::Auto),
                mouse_sensitivity: Some(1.0),
                raw_mouse: None,
                flip_scroll: Some(false),
                nintendo_layout: None,
            },
            default_region: RegionSettings {
                timezone: Some("UTC".into()),
                language: Some("en-US".into()),
                region_format: None,
            },
            default_input: InputSettings {
                keyboard: Some(KeyboardLayout {
                    layout: "us".into(),
                    variant: String::new(),
                }),
                match_cursor: Some(MatchCursor::Auto),
                mouse_sensitivity: Some(1.0),
                raw_mouse: Some(false),
                flip_scroll: Some(false),
                nintendo_layout: Some(false),
            },
            parked_session_stopped: false,
        }),
        profile_preferences: ready(ProfilePreferences {
            default_profile_id: None,
            global_default_profile_id: Some(fake_profiles()[0].id.clone()),
            user_overrides_allowed: Some(true),
            steam_dialogs: None,
        }),
        storage: ready(vec![
            StorageItem {
                app_id: fake_id(1),
                app_name: "Rally Forever".into(),
                bytes_used: 3_400_000_000,
                last_used_at_unix_ms: Some(NOW_MS - 2 * DAY_MS),
            },
            StorageItem {
                app_id: fake_id(2),
                app_name: "Signal Lost".into(),
                bytes_used: 820_000_000,
                last_used_at_unix_ms: Some(NOW_MS - 30 * 60_000),
            },
            StorageItem {
                app_id: fake_id(3),
                app_name: "Quiet Harbour".into(),
                bytes_used: 64_000_000,
                last_used_at_unix_ms: None,
            },
        ]),
        ..AccountState::default()
    }
}

/// A live session of the fake library's first app, running for 24 minutes.
pub fn fake_live_session() -> SessionRecord {
    SessionRecord {
        stream_profile_id: None,
        id: Uuid::from_u128(0x5E55),
        app_id: fake_id(1),
        state: ServerSessionState::Running,
        state_detail: None,
        stream: StreamDescription {
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 15_000,
            codec: None,
            microphone_granted: false,
            rungs: Vec::new(),
            external_resize_supported: None,
            external_width: None,
            external_height: None,
            external_owner: None,
            render_width: None,
            render_height: None,
            ui_scale: None,
            playout0_ms: None,
        },
        started_at_unix_ms: Some(NOW_MS - 24 * 60_000),
        host_id: Some(Uuid::from_u128(0x4057)),
        end_reason: None,
        error_message: None,
        transport: None,
        launch: RecordLaunch::default(),
    }
}

/// The Account page on `ui`'s section over the made-up account.
pub fn account_frame(ui: &AccountUi) -> Screen {
    account_frame_on(ui, crate::device::Form::Mac)
}

/// The Account page as `form` builds it (its device names, its TV rows).
fn account_frame_on(ui: &AccountUi, form: crate::device::Form) -> Screen {
    let state = fake_account_state();
    let library = LibraryState::Ready {
        items: fake_items(),
        loaded_at_unix_ms: NOW_MS,
    };
    let profiles = ProfilesState::Ready(fake_profiles());
    let page = account_page(&AccountInput {
        account: &state,
        profiles: &profiles,
        library: &library,
        sessions: vec![fake_live_session()],
        ui,
        hud: crate::model::hud::HudPrefs::default(),
        hud_notice: None,
        swap_ab: false,
        launch_fullscreen: true,
        tcp_relays: Some(true),
        form,
        couch: false,
        home_couch: true,
        now_ms: NOW_MS,
        stream_live: false,
        can_resume: true,
        email: ACCOUNT.to_owned(),
        audio: fixture_audio(),
    });
    frame(Route::Account, Page::Account(page))
}

/// Account › Audio over the fake's three outputs, Fake Headphones chosen, macOS's permission
/// granted (U12).
fn fixture_audio() -> crate::model::account::AudioInput {
    use crate::model::audio::{self, MicPermission, SavedOutput};
    let devices = audio::fake_devices();
    let chosen = SavedOutput {
        uid: "fake-headphones".into(),
        name: "Fake Headphones".into(),
    };
    crate::model::account::AudioInput {
        can_capture: true,
        picks_output: true,
        permission: MicPermission::Granted,
        rows: audio::output_rows(Some(&chosen), &devices),
        note: audio::output_note(Some(&chosen), &devices, crate::device::Form::Mac),
    }
}

fn on(section: Section) -> AccountUi {
    AccountUi {
        section,
        ..AccountUi::default()
    }
}

pub fn account_fixtures() -> Vec<Fixture> {
    let mut out: Vec<Fixture> = Section::ALL
        .into_iter()
        .map(|section| {
            let name: &'static str = match section {
                Section::Profile => "account-profile",
                Section::Streaming => "account-streaming",
                Section::Region => "account-region",
                Section::Input => "account-input",
                Section::Audio => "account-audio",
                Section::Overlay => "account-overlay",
                Section::Appearance => "account-appearance",
                Section::Devices => "account-devices",
                Section::Password => "account-password",
                Section::Storage => "account-storage",
                Section::Sessions => "account-sessions",
            };
            let mut ui = on(section);
            if section == Section::Appearance {
                // Match system: the page's choice then says what each snapshot pass draws in
                // (dark, light); the default, Dark, would read wrong in the light one.
                ui.theme = account::ThemeChoice::System;
            }
            fixture(name, account_frame(&ui), Focused::Nothing)
        })
        .collect();
    let mut refused = on(Section::Password);
    refused.password.error = Some(account::PASSWORD_WRONG.to_owned());
    out.push(fixture(
        "account-password-error",
        account_frame(&refused),
        Focused::Nothing,
    ));
    // A focused text field (the first password field active, showing its focus border and caret).
    out.push(fixture(
        "account-password-focused",
        account_frame(&on(Section::Password)),
        Focused::Element(account::PASSWORD_CURRENT),
    ));
    // Disabled text fields (password change in flight: every field and the submit button off).
    let mut busy_password = on(Section::Password);
    account::PasswordDraft::set(&mut busy_password.password.current, "fixture-current-pass");
    account::PasswordDraft::set(&mut busy_password.password.new, "fixture-new-pass-123");
    account::PasswordDraft::set(&mut busy_password.password.confirm, "fixture-new-pass-123");
    busy_password.password.busy = Some(1);
    out.push(fixture(
        "account-password-busy",
        account_frame(&busy_password),
        Focused::Nothing,
    ));
    // An account picker dialog open over Stream quality (Default profile, first row focused).
    let mut picker = on(Section::Streaming);
    picker.dialog = Some(DialogState::Picker(account::PickerKind::DefaultProfile));
    out.push(fixture(
        "account-picker",
        account_frame(&picker),
        Focused::Element("account.pick.0"),
    ));
    let mut revoke = on(Section::Devices);
    revoke.dialog = Some(DialogState::Revoke(Uuid::from_u128(0xD002)));
    out.push(fixture(
        "account-revoke-confirm",
        account_frame(&revoke),
        Focused::Element(account::CONFIRM_CANCEL),
    ));
    // Sign out of this Mac, asked first (the Devices page's own card).
    let mut sign_out = on(Section::Devices);
    sign_out.dialog = Some(DialogState::SignOutHere);
    out.push(fixture(
        "account-signout-confirm",
        account_frame(&sign_out),
        Focused::Element(account::CONFIRM_CANCEL),
    ));
    let mut end = on(Section::Sessions);
    end.dialog = Some(DialogState::EndSession(Uuid::from_u128(0x5E55)));
    out.push(fixture(
        "account-end-confirm",
        account_frame(&end),
        Focused::Element(account::CONFIRM_CANCEL),
    ));
    // A refused save (council round 1): the attempted language kept, Retry and Details, the
    // server's words under Details when open.
    for (name, open) in [
        ("account-save-failed", false),
        ("account-save-failed-details", true),
    ] {
        let mut failed = on(Section::Region);
        failed.pending.push(account::Pending {
            seq: 1,
            section: Section::Region,
            shown: account::Shown::Region(quasar_client_core::player::RegionInputPatch {
                language: Some(quasar_client_core::player::FieldUpdate::Set("fr-FR".into())),
                ..Default::default()
            }),
            ok_text: String::new(),
            fail_text: "Could not save your region settings.".into(),
            answered_at: None,
            failed: Some(account::SaveFailure {
                // What `save_cause` says for a retryable refusal: nothing past "Could not save".
                cause: String::new(),
                details: "server error 500 (internal)".into(),
                retry: true,
            }),
        });
        failed.details = open.then_some(Section::Region);
        // The ring where a key leaves it: on Retry, and on Details once it is pressed (the
        // ids `account::save_retry_id` and `save_details_id` give).
        let focus = if open {
            "account.save.region.details"
        } else {
            "account.save.region.retry"
        };
        out.push(fixture(
            name,
            account_frame(&failed),
            Focused::Element(focus),
        ));
    }
    out.push(fixture(
        "account-focus",
        account_frame(&on(Section::Devices)),
        Focused::Element("account.section.devices"),
    ));
    // Amendment 109: an editable `text` setting and server-described `options` on Region
    // (populated draft with Save enabled, plus empty field with placeholder visible and Save
    // disabled).
    out.push(fixture(
        "account-described-text",
        account_described_text_frame(Some("en-GB")),
        Focused::Nothing,
    ));
    out.push(fixture(
        "account-described-text-empty",
        account_described_text_frame(None),
        Focused::Nothing,
    ));
    out
}

/// Account › Region with a server-described editable `text` field and server-supplied `options`.
fn account_described_text_frame(draft: Option<&str>) -> Screen {
    let mut state = fake_account_state();
    state.settings_descriptor = ready(DescribedSettings::Described(SettingsDescriptor {
        revision: "fixture-text-1".into(),
        groups: vec![SettingsGroup {
            id: "region".into(),
            title: "Region".into(),
            description: Some("Used by your games from your next launch.".into()),
            fields: vec![
                SettingsField {
                    binding: SettingBinding::RegionInput(RegionInputField::Timezone),
                    kind: FieldKind::Timezone,
                    label: "Time zone".into(),
                    help: None,
                    options: vec![
                        SettingsOption {
                            value: "Europe/London".into(),
                            label: "London (Server)".into(),
                        },
                        SettingsOption {
                            value: "Mars/Olympus".into(),
                            label: "Olympus Mons".into(),
                        },
                    ],
                    read_only: false,
                },
                SettingsField {
                    binding: SettingBinding::RegionInput(RegionInputField::Language),
                    kind: FieldKind::Text {
                        pattern: SettingsPattern::compile("^[a-z]{2,3}-[A-Z]{2}$"),
                        max_length: Some(12),
                    },
                    label: "Language tag".into(),
                    help: Some("BCP-47 tag, e.g. en-GB.".into()),
                    options: Vec::new(),
                    read_only: false,
                },
                SettingsField {
                    binding: SettingBinding::RegionInput(RegionInputField::RegionFormat),
                    kind: FieldKind::Choice { pattern: None },
                    label: "Region format".into(),
                    help: Some("For dates, numbers and time.".into()),
                    options: vec![
                        SettingsOption {
                            value: "en-GB".into(),
                            label: "UK Format".into(),
                        },
                        SettingsOption {
                            value: "eo-XX".into(),
                            label: "Esperanto (Server)".into(),
                        },
                    ],
                    read_only: false,
                },
            ],
        }],
    }));
    let mut ui = on(Section::Region);
    if let Some(text) = draft {
        ui.set_text_draft(
            SettingBinding::RegionInput(RegionInputField::Language),
            text.to_owned(),
            None,
        );
    }
    let library = LibraryState::Ready {
        items: fake_items(),
        loaded_at_unix_ms: NOW_MS,
    };
    let profiles = ProfilesState::Ready(fake_profiles());
    let page = account_page(&AccountInput {
        account: &state,
        profiles: &profiles,
        library: &library,
        sessions: vec![fake_live_session()],
        ui: &ui,
        hud: crate::model::hud::HudPrefs::default(),
        hud_notice: None,
        swap_ab: false,
        launch_fullscreen: true,
        tcp_relays: Some(true),
        form: crate::device::Form::Mac,
        couch: false,
        home_couch: true,
        now_ms: NOW_MS,
        stream_live: false,
        can_resume: true,
        email: ACCOUNT.to_owned(),
        audio: fixture_audio(),
    });
    frame(Route::Account, Page::Account(page))
}

/// The Account fixtures a form variant draws (`fixtures::form_variants`): the devices and
/// sessions sections and the sign-out confirm, built for `form` rather than the Mac.
pub fn account_screen_on(base: &str, form: crate::device::Form) -> Option<Screen> {
    let ui = match base {
        "account-devices" => on(Section::Devices),
        "account-sessions" => on(Section::Sessions),
        "account-signout-confirm" => {
            let mut ui = on(Section::Devices);
            ui.dialog = Some(DialogState::SignOutHere);
            ui
        }
        _ => return None,
    };
    Some(account_frame_on(&ui, form))
}
