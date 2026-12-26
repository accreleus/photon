//! The Account page (U10): its rules (formats, the password form, this Mac's preferences, the
//! overlay's items, region patches, the page and its dialogs) and the model driving it (loads on
//! entry, focus targets, optimistic saves rolled back on a refusal, the destructive
//! confirmations, a wrong current password, the theme kept on this Mac).

use super::*;
use crate::model::account::{
    self, account_page, apply_region, bytes, duration, initials, password_problem, relative_time,
    sensitivity_step, show_sensitivity, toggle_item, AccountInput, AccountUi, Block, DialogState,
    LocalPrefs, Section, ThemeChoice, Tone,
};
use crate::model::account_ui::password_words;
use crate::model::hud::{HudPrefs, Preset};
use crate::model::nav::Route;
use crate::model::FocusTarget;
use quasar_client_core::player::{
    AccountResource, AccountStatus, DeviceRecord, FieldUpdate, InputSettings, MatchCursor,
    PasswordChangeFailure, PasswordChangeState, PlayerProblem, ProblemKind, ProfilesState,
    RegionInput, RegionInputPatch, RegionSettings,
};

// --- the rules ---------------------------------------------------------------------------------

#[test]
fn figures_read_as_the_web_client_writes_them() {
    assert_eq!(bytes(512), "512 B");
    assert_eq!(bytes(1536), "1.5 KB");
    assert_eq!(bytes(3_400_000_000), "3.2 GB");
    assert_eq!(bytes(64_000_000), "61 MB");
    let now = 1_800_000_000_000;
    assert_eq!(relative_time(now, now - 10_000), "just now");
    assert_eq!(relative_time(now, now - 5 * 60_000), "5 minutes ago");
    assert_eq!(relative_time(now, now - 3_600_000), "1 hour ago");
    assert_eq!(relative_time(now, now - 86_400_000), "yesterday");
    assert_eq!(relative_time(now, now - 4 * 86_400_000), "4 days ago");
    assert!(relative_time(now, now - 90 * 86_400_000).ends_with("2026"));
    assert_eq!(duration(now, Some(now - 24 * 60_000)), "24 min");
    assert_eq!(duration(now, Some(now - 72 * 60_000)), "1 h 12 min");
    assert_eq!(duration(now, None), "—");
    assert_eq!(initials("alex"), "AL");
}

#[test]
fn the_password_form_checks_what_it_can_before_sending() {
    assert!(password_problem("", "", "").is_some());
    assert_eq!(
        password_problem("old-password", "a-new-password", "another-one"),
        Some(account::PASSWORD_MISMATCH)
    );
    assert_eq!(
        password_problem("old-password", "short", "short"),
        Some(account::PASSWORD_WEAK)
    );
    assert_eq!(
        password_problem("old-password", "twelve-chars", "twelve-chars"),
        None
    );
}

#[test]
fn a_refused_password_change_is_worded_from_its_failure_never_its_message() {
    use crate::model::account_ui::{
        PASSWORD_FAILED, PASSWORD_HTTPS, PASSWORD_RETRY, PASSWORD_SIGNED_OUT,
    };
    use PasswordChangeFailure::{CurrentPasswordRejected, HttpsRequired, Rejected};
    let retryable = |kind, message: &str| PlayerProblem {
        retryable: true,
        ..problem(kind, message)
    };
    // Messages that would mislead a substring match: the mapping must not read them.
    let decoy = "validation_failed: invalid_credentials 400 too short";
    // 401 invalid_credentials.
    assert_eq!(
        password_words(
            CurrentPasswordRejected,
            &problem(ProblemKind::Authentication, decoy)
        ),
        account::PASSWORD_WRONG
    );
    // 400 validation_failed: a control problem not worth retrying, whatever it says.
    assert_eq!(
        password_words(Rejected, &problem(ProblemKind::Control, "server error")),
        account::PASSWORD_WEAK
    );
    assert_eq!(
        password_words(Rejected, &problem(ProblemKind::Control, "")),
        account::PASSWORD_WEAK
    );
    // 401 unauthorized: the token is dead, even when the words mention validation.
    assert_eq!(
        password_words(Rejected, &problem(ProblemKind::Authentication, decoy)),
        PASSWORD_SIGNED_OUT
    );
    // A transport failure, a 5xx, a 429: retryable, even when the words say 400.
    assert_eq!(
        password_words(Rejected, &retryable(ProblemKind::Control, decoy)),
        PASSWORD_RETRY
    );
    // Plain HTTP: the server's own words, or ours when it sent none.
    assert_eq!(
        password_words(
            HttpsRequired,
            &problem(ProblemKind::HttpsRequired, "Use https://a.example.")
        ),
        "Use https://a.example."
    );
    assert_eq!(
        password_words(HttpsRequired, &problem(ProblemKind::HttpsRequired, " ")),
        PASSWORD_HTTPS
    );
    // 426: core's words name the version.
    assert_eq!(
        password_words(
            Rejected,
            &problem(ProblemKind::Compatibility, "Update Photon to 0.7.")
        ),
        "Update Photon to 0.7."
    );
    assert_eq!(
        password_words(Rejected, &problem(ProblemKind::Compatibility, "")),
        PASSWORD_FAILED
    );
    // Anything else core refused on its own: its words.
    assert_eq!(
        password_words(
            Rejected,
            &problem(ProblemKind::InvalidAction, "Stop the stream first.")
        ),
        "Stop the stream first."
    );
}

#[test]
fn this_macs_preferences_round_trip_and_garbage_reads_as_the_defaults() {
    let prefs = LocalPrefs {
        theme: ThemeChoice::Light,
        text_size: account::TextSize::Largest,
        swap_ab: true,
        launch_fullscreen: false,
        tcp_relays: false,
        window: Some(crate::model::window::SavedWindow {
            x: 200.0,
            y: 80.0,
            width: 1300.0,
            height: 820.0,
            fullscreen: true,
            display: Some(42),
        }),
        audio_output: Some(crate::model::audio::SavedOutput {
            uid: "hp".into(),
            name: "Headphones".into(),
        }),
        touch: crate::model::touch::TouchPrefs {
            pad: crate::model::touch::PadChoice::Hidden,
            split: true,
        },
    };
    assert_eq!(LocalPrefs::decode(&prefs.encode()), prefs);
    // A file from before U11: launch in full screen is on, no window kept.
    let old = LocalPrefs::decode(b"theme=light\nswap_ab=false\n");
    assert!(old.launch_fullscreen);
    assert!(old.tcp_relays, "on until turned off");
    assert_eq!(old.window, None);
    assert_eq!(LocalPrefs::decode(b"\xff\xfe"), LocalPrefs::default());
    assert_eq!(
        LocalPrefs::decode(b"theme=purple\nunknown=1\n"),
        LocalPrefs::default()
    );
    // Dark until the person picks another (design language §7), stored or not.
    assert_eq!(ThemeChoice::default(), ThemeChoice::Dark);
    assert_eq!(LocalPrefs::default().theme, ThemeChoice::Dark);
    assert_eq!(LocalPrefs::decode(b"").theme, ThemeChoice::Dark);
}

#[test]
fn appearance_shows_dark_selected_by_default() {
    let state = signed_in();
    let page = page_for(
        &AccountUi {
            section: Section::Appearance,
            ..AccountUi::default()
        },
        &state,
    );
    let selected: Vec<&str> = page
        .card
        .blocks
        .iter()
        .flat_map(|b| match b {
            Block::Choice { options, .. } => options.as_slice(),
            _ => &[],
        })
        .filter(|o| o.selected)
        .map(|o| o.id.as_str())
        .collect();
    assert_eq!(
        selected,
        [
            "account.appearance.theme.dark",
            "account.appearance.text.system"
        ]
    );
}

#[test]
fn sensitivity_steps_in_eighths_of_a_power_of_two_between_a_quarter_and_four() {
    assert_eq!(sensitivity_step(1.0, true), 1.091);
    assert_eq!(sensitivity_step(1.0, false), 0.917);
    assert_eq!(sensitivity_step(4.0, true), 4.0);
    assert_eq!(sensitivity_step(0.25, false), 0.25);
    assert_eq!(show_sensitivity(1.0), "1×");
    assert_eq!(show_sensitivity(1.091), "1.09×");
}

#[test]
fn turning_an_overlay_item_off_moves_the_preset_to_custom() {
    let prefs = HudPrefs::default();
    let toggled = toggle_item(prefs, "codec").expect("a known item");
    assert!(!toggled.items.codec);
    assert_eq!(toggled.preset, Preset::Custom);
    let back = toggle_item(toggled, "codec").unwrap();
    assert_eq!(back.preset, Preset::Full);
    assert!(toggle_item(prefs, "nothing").is_none());
}

fn region_value() -> RegionInput {
    RegionInput {
        region: RegionSettings {
            timezone: Some("Europe/London".into()),
            language: None,
            region_format: None,
        },
        input: InputSettings {
            match_cursor: Some(MatchCursor::Auto),
            mouse_sensitivity: Some(1.0),
            ..InputSettings::default()
        },
        default_region: RegionSettings {
            timezone: Some("UTC".into()),
            language: Some("en-US".into()),
            region_format: None,
        },
        default_input: InputSettings::default(),
        parked_session_stopped: false,
    }
}

#[test]
fn a_region_patch_shows_on_top_of_the_confirmed_value() {
    let shown = apply_region(
        &region_value(),
        &RegionInputPatch {
            timezone: Some(FieldUpdate::Clear),
            language: Some(FieldUpdate::Set("de-DE".into())),
            flip_scroll: Some(FieldUpdate::Set(true)),
            ..RegionInputPatch::default()
        },
    );
    assert_eq!(shown.region.timezone, None);
    assert_eq!(shown.region.language.as_deref(), Some("de-DE"));
    assert_eq!(shown.input.flip_scroll, Some(true));
    assert_eq!(shown.input.mouse_sensitivity, Some(1.0), "untouched");
}

fn device(n: u128, current: bool) -> DeviceRecord {
    DeviceRecord {
        id: uuid::Uuid::from_u128(n),
        name: None,
        device_key: Some(format!("{n:08}ffffffff")),
        current,
        trusted: false,
        first_seen_at_unix_ms: 0,
        last_seen_at_unix_ms: 0,
        active_session_id: None,
    }
}

fn problem(kind: ProblemKind, message: &str) -> PlayerProblem {
    PlayerProblem {
        retryable: false,
        kind,
        message: message.into(),
        session_id: None,
        retry_after_secs: None,
        min_client_version: None,
        latest_client_version: None,
        launch_failure: None,
        launch_refusal: None,
        server_failure: None,
        home_in_use_reason: None,
        cause: Default::default(),
    }
}

fn ready<T>(value: T) -> AccountResource<T> {
    AccountResource {
        status: AccountStatus::Ready,
        value: Some(value),
        failure: None,
    }
}

fn page_for(ui: &AccountUi, state: &PlayerState) -> account::Account {
    account_page(&AccountInput {
        account: &state.account,
        profiles: &state.profiles,
        library: &state.library,
        sessions: state.resumable_sessions.clone(),
        ui,
        hud: HudPrefs::default(),
        hud_notice: None,
        swap_ab: false,
        launch_fullscreen: true,
        tcp_relays: Some(true),
        form: crate::device::Form::Mac,
        couch: false,
        home_couch: true,
        now_ms: 0,
        stream_live: false,
        can_resume: true,
        email: "alex@example.com".into(),
        audio: account::AudioInput::default(),
    })
}

#[test]
fn the_page_lists_every_section_and_the_selected_ones_card() {
    let state = signed_in();
    let page = page_for(&AccountUi::default(), &state);
    assert_eq!(page.sections.len(), 11);
    assert_eq!(page.selected, Section::Profile);
    assert!(page.sections[0].selected);
    assert_eq!(page.card.title, "Profile");
    assert!(matches!(page.card.blocks[0], Block::Identity { .. }));
    // My sessions with nothing live says so.
    let sessions = page_for(
        &AccountUi {
            section: Section::Sessions,
            ..AccountUi::default()
        },
        &state,
    );
    assert!(
        matches!(&sessions.card.blocks[0], Block::Empty { title, .. } if title == "Nothing running")
    );
}

#[test]
fn a_revoke_confirmation_opens_on_cancel() {
    let mut state = signed_in();
    state.account.devices = ready(vec![device(1, true), device(2, false)]);
    let ui = AccountUi {
        section: Section::Devices,
        dialog: Some(DialogState::Revoke(uuid::Uuid::from_u128(2))),
        ..AccountUi::default()
    };
    let page = page_for(&ui, &state);
    let dialog = page.dialog.expect("a confirmation");
    assert_eq!(dialog.focus, account::CONFIRM_CANCEL);
    assert_eq!(dialog.buttons[0].id, account::CONFIRM_CANCEL);
    assert_eq!(dialog.title, "Revoke device");
    // Modal: only its two buttons are listed.
    let screen = Screen::Frame(crate::screens::Frame {
        route: Route::Account,
        can_go_back: false,
        can_go_forward: false,
        account: String::new(),
        server: String::new(),
        problem: None,
        not_remembered: None,
        page: crate::screens::Page::Account(page_for(&ui, &state)),
        palette: None,
        toast: None,
        account_menu: false,
        couch_leave: false,
        summary: None,
    });
    let ids: Vec<String> = crate::elements::elements(&screen)
        .into_iter()
        .map(|e| e.id)
        .collect();
    assert_eq!(ids, [account::CONFIRM_CANCEL, account::CONFIRM_OK]);
}

/// Rename device's example name is in this device's words: no "Living-room Mac" on an iPhone.
#[test]
fn the_rename_placeholder_names_this_kind_of_device() {
    use crate::device::Form;
    let state = signed_in();
    let ui = AccountUi {
        section: Section::Devices,
        dialog: Some(DialogState::Rename {
            device: uuid::Uuid::from_u128(1),
            draft: String::new(),
        }),
        ..AccountUi::default()
    };
    for (form, want) in [
        (Form::Mac, "Living-room Mac"),
        (Form::Desktop, "Living-room PC"),
        (Form::Phone, "My iPhone"),
        (Form::Pad, "My iPad"),
        (Form::Tv, "Living-room Apple TV"),
    ] {
        let page = account_page(&AccountInput {
            account: &state.account,
            profiles: &state.profiles,
            library: &state.library,
            sessions: Vec::new(),
            ui: &ui,
            hud: HudPrefs::default(),
            hud_notice: None,
            swap_ab: false,
            launch_fullscreen: true,
            tcp_relays: Some(true),
            form,
            couch: false,
            home_couch: true,
            now_ms: 0,
            stream_live: false,
            can_resume: true,
            email: "alex@example.com".into(),
            audio: account::AudioInput::default(),
        });
        let field = page
            .dialog
            .and_then(|dialog| dialog.field)
            .expect("its field");
        assert_eq!(field.placeholder, want, "{form:?}");
    }
}

#[test]
fn this_devices_card_offers_the_sign_out_not_a_revoke() {
    let mut state = signed_in();
    state.account.devices = ready(vec![device(1, true), device(2, false)]);
    let ui = AccountUi {
        section: Section::Devices,
        ..AccountUi::default()
    };
    let page = page_for(&ui, &state);
    let buttons: Vec<(String, String)> = page
        .card
        .blocks
        .iter()
        .flat_map(|b| match b {
            Block::Item { item } => item.buttons.clone(),
            _ => Vec::new(),
        })
        .map(|b| (b.id, b.label))
        .collect();
    let this = account::device_id(uuid::Uuid::from_u128(1), "sign-out");
    let other = account::device_id(uuid::Uuid::from_u128(2), "revoke");
    assert!(buttons.contains(&(this, account::sign_out_here(crate::device::Form::Mac))));
    assert!(buttons.contains(&(other, "Revoke".to_owned())));
    assert!(!buttons
        .iter()
        .any(|(id, _)| *id == account::device_id(uuid::Uuid::from_u128(1), "revoke")));
    // Its confirmation says what it does: this Mac signed out, the record kept.
    let ui = AccountUi {
        dialog: Some(DialogState::SignOutHere),
        ..ui
    };
    let dialog = page_for(&ui, &state).dialog.expect("a confirmation");
    assert_eq!(
        dialog.title,
        account::sign_out_here(crate::device::Form::Mac)
    );
    assert_eq!(dialog.focus, account::CONFIRM_CANCEL);
    assert!(dialog.body[0].contains("signs this Mac out and forgets its sign-in here"));
    assert!(dialog.body[1].contains("stays in your device list"));
    assert_eq!(dialog.buttons[1].label, "Sign out");
}

#[test]
fn passwords_are_never_in_the_page_props() {
    let state = signed_in();
    let mut ui = AccountUi {
        section: Section::Password,
        ..AccountUi::default()
    };
    account::PasswordDraft::set(&mut ui.password.current, "a-secret-password");
    let page = page_for(&ui, &state);
    let debug = format!("{page:?}");
    assert!(!debug.contains("a-secret-password"));
    let field = page
        .card
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Field { field, .. } if field.id == account::PASSWORD_CURRENT => Some(field),
            _ => None,
        })
        .expect("the current password field");
    assert!(field.text.is_empty());
    assert_eq!(field.secret.as_ref().unwrap().as_str(), "a-secret-password");
}

// --- the model ---------------------------------------------------------------------------------

/// A signed-in state with an account behind it: devices (this Mac and another), region and
/// input, a live session.
fn account_state() -> PlayerState {
    let mut state = home_state(&["Rally Forever", "Orbital Garden"]);
    state.account.devices = ready(vec![device(1, true), device(2, false)]);
    state.account.region_input = ready(region_value());
    state.profiles = ProfilesState::Unloaded;
    state.resumable_sessions = vec![life_tests_record()];
    state
}

fn life_tests_record() -> quasar_client_core::player::SessionRecord {
    use quasar_client_core::player::{
        RecordLaunch, ServerSessionState, SessionRecord, StreamDescription,
    };
    SessionRecord {
        stream_profile_id: None,
        id: uuid::Uuid::from_u128(0x5e55),
        app_id: uuid::Uuid::from_u128(1),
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
        started_at_unix_ms: None,
        host_id: None,
        end_reason: None,
        error_message: None,
        transport: None,
        launch: RecordLaunch::default(),
    }
}

fn account_rig(store: &Store) -> (Rig, Rc<ScriptedRuntime>) {
    let (mut rig, runtime) = playing_home_rig(store, account_state());
    assert!(rig.model.navigate(Route::Account));
    (rig, runtime)
}

fn account_of(rig: &Rig) -> account::Account {
    match rig.screen() {
        Screen::Frame(crate::screens::Frame {
            page: crate::screens::Page::Account(page),
            ..
        }) => page,
        other => panic!("not Account: {other:?}"),
    }
}

fn notice_of(page: &account::Account) -> Option<(String, Tone)> {
    page.card.blocks.iter().rev().find_map(|b| match b {
        Block::Note { text, tone, .. } if *tone != Tone::Muted && *tone != Tone::Warn => {
            Some((text.clone(), *tone))
        }
        _ => None,
    })
}

#[test]
fn entering_account_reads_its_data_and_focuses_the_selected_section() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    for load in [
        "LoadProfile",
        "LoadDevices",
        "LoadUiPreferences",
        "LoadRegionInput",
        "LoadSettingsDescriptor",
        "LoadProfilePreferences",
        "LoadStorage",
        "LoadProfiles",
        "DiscoverSessions",
    ] {
        assert!(count_dispatched(&runtime, load) >= 1, "{load}");
    }
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(Section::Profile.id()))
    );
    // A section row selects it and enters its card.
    rig.model.activate(&Section::Input.id()).unwrap();
    assert_eq!(account_of(&rig).selected, Section::Input);
    let first = account_of(&rig).first_control().expect("a control");
    assert_eq!(rig.model.take_focus(), Some(FocusTarget::Element(first)));
}

/// A refused save keeps the attempted choice on screen, says what failed in plain words (never
/// the server's raw words as the line), offers Retry and puts the server's message under
/// Details; Retry sends the same change again, and its success gives way as any save does.
#[test]
fn a_refused_save_keeps_the_choice_offers_retry_and_puts_the_cause_under_details() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    rig.model.activate(&Section::Input.id()).unwrap();
    const FLIP_SCROLL: &str = "account.described.region_input.input.flip_scroll";
    let flip = |rig: &Rig| {
        account_of(rig).card.blocks.iter().find_map(|b| match b {
            Block::Switch { switch, .. } if switch.id == FLIP_SCROLL => Some(switch.on),
            _ => None,
        })
    };
    let buttons = |rig: &Rig| -> Vec<(String, String)> {
        account_of(rig)
            .card
            .blocks
            .iter()
            .flat_map(|b| match b {
                Block::Buttons { buttons } => buttons
                    .iter()
                    .map(|b| (b.id.clone(), b.label.clone()))
                    .collect(),
                _ => Vec::new(),
            })
            .collect()
    };
    let retry = account::save_retry_id(Section::Input);
    let details = account::save_details_id(Section::Input);
    assert_eq!(flip(&rig), Some(false));
    rig.model.activate(FLIP_SCROLL).unwrap();
    assert_eq!(flip(&rig), Some(true), "shown at once");
    // A second change waits for the first (one save at a time).
    assert!(rig.model.activate(FLIP_SCROLL).is_err());
    // The server refuses with a 500: core keeps its value and records the failure.
    let raw = "server error 500 (internal)";
    {
        let mut player = runtime.player.borrow_mut();
        player.account.region_input.status = AccountStatus::Failed;
        player.account.region_input.failure = Some(PlayerProblem {
            retryable: true,
            ..problem(ProblemKind::Control, raw)
        });
    }
    runtime.run_jobs();
    rig.model.drain();
    assert_eq!(flip(&rig), Some(true), "the attempted choice is kept");
    let (text, tone) = notice_of(&account_of(&rig)).expect("a status line");
    assert_eq!(tone, Tone::Error);
    // Said once (council round 2): Retry is the way on.
    assert_eq!(
        text,
        "Could not save your input settings. Your choice is kept."
    );
    assert!(!text.contains("500"), "no raw code on the line: {text}");
    assert_eq!(
        buttons(&rig),
        [
            (retry.clone(), "Retry".to_owned()),
            (details.clone(), "Details".to_owned())
        ]
    );
    let page = account_of(&rig);
    let listed = |id: &str| {
        page.card
            .blocks
            .iter()
            .any(|b| b.controls().iter().any(|c| c.id == id))
    };
    assert!(
        listed(&retry) && listed(&details),
        "Retry and Details take focus"
    );
    // Details shows the server's own words.
    rig.model.activate(&details).unwrap();
    assert!(account_of(&rig)
        .card
        .blocks
        .iter()
        .any(|b| matches!(b, Block::Note { text, tone: Tone::Muted, .. } if text == raw)));
    assert!(buttons(&rig).contains(&(details.clone(), "Hide details".to_owned())));
    // Retry: the same change again, and this time the server takes it.
    let worker_sent = |runtime: &ScriptedRuntime| {
        let player = runtime.player.borrow();
        let sent = player.dispatched.iter();
        sent.filter(|a| a.contains("UpdateRegionInput")).count()
    };
    let sent = worker_sent(&runtime);
    runtime.player.borrow_mut().account.region_input = ready(region_value());
    rig.model.activate(&retry).unwrap();
    assert_eq!(flip(&rig), Some(true), "still shown while it is out");
    assert!(
        buttons(&rig).iter().all(|(id, _)| *id != retry),
        "Retry gives way to Saving…"
    );
    runtime.run_jobs();
    rig.model.drain();
    assert_eq!(worker_sent(&runtime), sent + 1);
    let (text, tone) = notice_of(&account_of(&rig)).expect("a status line");
    assert_eq!(
        (text.as_str(), tone),
        ("Saved. Applies from your next launch.", Tone::Ok)
    );
    assert!(rig.model.activate(&retry).is_err(), "nothing left to retry");
}

/// Send the oldest change of a device that is waiting, and have the server refuse or take it.
fn answer_a_device_change(rig: &mut Rig, runtime: &ScriptedRuntime, taken: bool) {
    {
        let devices = &mut runtime.player.borrow_mut().account.devices;
        devices.status = if taken {
            AccountStatus::Ready
        } else {
            AccountStatus::Failed
        };
        devices.failure = (!taken).then(|| PlayerProblem {
            retryable: true,
            ..problem(ProblemKind::Control, "no")
        });
    }
    assert!(runtime.run_one_job(), "a change is waiting");
    rig.model.drain();
}

/// Whether the page shows device `n` as trusted.
fn shown_trusted(rig: &Rig, n: u128) -> bool {
    let id = account::device_id(uuid::Uuid::from_u128(n), "trusted");
    let page = account_of(rig);
    let mut switches = page.card.blocks.iter().filter_map(|block| match block {
        Block::Item { item } => item.switch.as_ref(),
        _ => None,
    });
    switches
        .find(|switch| switch.id == id)
        .expect("the switch")
        .on
}

/// #452: "Trusted device" switched on and off again while both answers are out. The server refuses
/// the first change and takes the second: the page shows the second, with nothing to retry, also
/// once core has it.
#[test]
fn a_refused_trust_gives_way_to_a_later_one_that_was_accepted() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    rig.model.activate(&Section::Devices.id()).unwrap();
    runtime.run_jobs();
    rig.model.drain();
    let trusted = account::device_id(uuid::Uuid::from_u128(2), "trusted");
    rig.model.activate(&trusted).unwrap();
    assert!(shown_trusted(&rig, 2), "shown at once");
    rig.model.activate(&trusted).unwrap();
    assert!(!shown_trusted(&rig, 2), "and off again");

    answer_a_device_change(&mut rig, &runtime, false);
    answer_a_device_change(&mut rig, &runtime, true);
    runtime.publish(account_state());
    rig.model.tick();
    assert!(!shown_trusted(&rig, 2), "the refused choice came back");
    let retry = account::save_retry_id(Section::Devices);
    assert!(
        rig.model.activate(&retry).is_err(),
        "nothing is left to retry"
    );
}

/// The refused change of one device stays, with its Retry, when another device's is accepted.
#[test]
fn a_refused_trust_stays_when_another_devices_is_accepted() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    rig.model.activate(&Section::Devices.id()).unwrap();
    runtime.run_jobs();
    rig.model.drain();
    for n in [1, 2] {
        let trusted = account::device_id(uuid::Uuid::from_u128(n), "trusted");
        rig.model.activate(&trusted).unwrap();
    }
    answer_a_device_change(&mut rig, &runtime, false);
    answer_a_device_change(&mut rig, &runtime, true);
    runtime.publish(account_state());
    rig.model.tick();
    assert!(shown_trusted(&rig, 1), "the refused choice is kept");
    let retry = account::save_retry_id(Section::Devices);
    rig.model.activate(&retry).expect("and can be tried again");
}

/// Give device `n` the name `name` in the dialog, and press Save.
fn rename_device(rig: &mut Rig, n: u128, name: &str) {
    let rename = account::device_id(uuid::Uuid::from_u128(n), "rename");
    rig.model.activate(&rename).unwrap();
    rig.model.account_field_changed(account::RENAME_FIELD, name);
    rig.model.activate(account::RENAME_SAVE).unwrap();
}

/// A refused name stays, with its Retry, when a "Trusted device" of the same device is accepted.
#[test]
fn a_refused_name_stays_when_a_trust_of_the_same_device_is_accepted() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    rig.model.activate(&Section::Devices.id()).unwrap();
    runtime.run_jobs();
    rig.model.drain();
    rename_device(&mut rig, 2, "Sofa");
    let trusted = account::device_id(uuid::Uuid::from_u128(2), "trusted");
    rig.model.activate(&trusted).unwrap();
    answer_a_device_change(&mut rig, &runtime, false);
    answer_a_device_change(&mut rig, &runtime, true);
    runtime.publish(account_state());
    rig.model.tick();
    let named = |block: &Block| matches!(block, Block::Item { item } if item.title == "Sofa");
    assert!(
        account_of(&rig).card.blocks.iter().any(named),
        "the refused name is kept"
    );
    let retry = account::save_retry_id(Section::Devices);
    rig.model.activate(&retry).expect("and can be tried again");
}

/// What Retry sends to the server after it refused every change in `change`, each made while the
/// answers were out: the actions named `action`, as they are written.
fn retried(action: &str, change: impl Fn(&mut Rig)) -> Vec<String> {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    rig.model.activate(&Section::Devices.id()).unwrap();
    runtime.run_jobs();
    rig.model.drain();
    change(&mut rig);
    for _ in 0..2 {
        answer_a_device_change(&mut rig, &runtime, false);
    }
    // The server still has what it had, and takes a change now.
    runtime.player.borrow_mut().account.devices = account_state().account.devices;
    let before = runtime.player.borrow().dispatched.len();
    let retry = account::save_retry_id(Section::Devices);
    rig.model.activate(&retry).expect("Retry is offered");
    runtime.run_jobs();
    let player = runtime.player.borrow();
    let sent = player.dispatched[before..].iter();
    sent.filter(|a| a.contains(action)).cloned().collect()
}

/// Two changes of one thing were out and the server refused both: Retry sends the last choice
/// alone. Sent after the first, it would be dropped as changed since, and the first would stay.
#[test]
fn retry_sends_only_the_last_of_two_refused_changes() {
    let trusted = account::device_id(uuid::Uuid::from_u128(2), "trusted");
    let sent = retried("SetDeviceTrusted", |rig| {
        rig.model.activate(&trusted).unwrap();
        rig.model.activate(&trusted).unwrap();
    });
    assert_eq!(sent.len(), 1, "one change is sent: {sent:?}");
    assert!(sent[0].contains("trusted: false"), "the last: {sent:?}");

    let sent = retried("RenameDevice", |rig| {
        rename_device(rig, 2, "Attic");
        rename_device(rig, 2, "Barn");
    });
    assert_eq!(sent.len(), 1, "one change is sent: {sent:?}");
    assert!(sent[0].contains("Barn"), "the last: {sent:?}");
}

/// Account's devices, loaded in core too, with the two changes `change` makes of device 2 waiting.
fn two_changes(change: impl Fn(&mut Rig)) -> (Rig, Rc<ScriptedRuntime>) {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    rig.model.activate(&Section::Devices.id()).unwrap();
    runtime.run_jobs();
    rig.model.drain();
    runtime.player.borrow_mut().account.devices = account_state().account.devices;
    change(&mut rig);
    (rig, runtime)
}

/// Device 2 is now so in core, and on the server.
fn device_two_is(runtime: &ScriptedRuntime, now: impl Fn(&mut DeviceRecord)) {
    let mut player = runtime.player.borrow_mut();
    now(&mut player.account.devices.value.as_mut().unwrap()[1]);
}

/// Press Retry, and have the server take what is sent: the changes of a device that were sent, and
/// whether the page says that something changed since.
fn retry_the_devices(rig: &mut Rig, runtime: &ScriptedRuntime) -> (Vec<String>, bool) {
    let before = runtime.player.borrow().dispatched.len();
    let retry = account::save_retry_id(Section::Devices);
    rig.model.activate(&retry).expect("Retry is offered");
    answer_a_device_change(rig, runtime, true);
    let changes = ["RenameDevice", "SetDeviceTrusted"];
    let sent = runtime.player.borrow().dispatched[before..]
        .iter()
        .filter(|action| changes.iter().any(|change| action.contains(change)))
        .cloned()
        .collect();
    let elsewhere = crate::model::account_ui::CHANGED_ELSEWHERE;
    let says =
        |block: &Block| matches!(block, Block::Note { text, .. } if text.as_str() == elsewhere);
    (sent, account_of(rig).card.blocks.iter().any(says))
}

/// The "Trusted device" switch of device 2, pressed.
fn switch_trusted(rig: &mut Rig) {
    let trusted = account::device_id(uuid::Uuid::from_u128(2), "trusted");
    rig.model.activate(&trusted).unwrap();
}

/// #456: two changes of one thing were out, the server took the first and refused the second. The
/// first is the person's own and no change from elsewhere: Retry sends the second.
#[test]
fn retry_knows_the_persons_own_change_before_it() {
    let (mut rig, runtime) = two_changes(|rig| {
        switch_trusted(rig);
        switch_trusted(rig);
    });
    answer_a_device_change(&mut rig, &runtime, true);
    device_two_is(&runtime, |device| device.trusted = true);
    answer_a_device_change(&mut rig, &runtime, false);
    let (sent, elsewhere) = retry_the_devices(&mut rig, &runtime);
    assert!(!elsewhere, "nothing changed elsewhere");
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains("trusted: false"), "{sent:?}");

    let (mut rig, runtime) = two_changes(|rig| {
        rename_device(rig, 2, "Attic");
        rename_device(rig, 2, "Barn");
    });
    answer_a_device_change(&mut rig, &runtime, true);
    device_two_is(&runtime, |device| device.name = Some("Attic".into()));
    answer_a_device_change(&mut rig, &runtime, false);
    let (sent, elsewhere) = retry_the_devices(&mut rig, &runtime);
    assert!(!elsewhere, "nothing changed elsewhere");
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains("Barn"), "{sent:?}");
}

/// #456: a name and a "Trusted device" of one device were out, and the server took one of them.
/// Retry sends the other, whichever it is and whichever came first.
#[test]
fn retry_of_one_thing_of_a_device_is_not_stopped_by_the_other() {
    let named = |device: &mut DeviceRecord| device.name = Some("Attic".into());
    let trusted = |device: &mut DeviceRecord| device.trusted = true;

    let (mut rig, runtime) = two_changes(|rig| {
        rename_device(rig, 2, "Attic");
        switch_trusted(rig);
    });
    answer_a_device_change(&mut rig, &runtime, false);
    answer_a_device_change(&mut rig, &runtime, true);
    device_two_is(&runtime, trusted);
    let (sent, elsewhere) = retry_the_devices(&mut rig, &runtime);
    assert!(!elsewhere && sent.len() == 1, "{sent:?}");
    assert!(sent[0].contains("Attic"), "{sent:?}");

    let (mut rig, runtime) = two_changes(|rig| {
        switch_trusted(rig);
        rename_device(rig, 2, "Attic");
    });
    answer_a_device_change(&mut rig, &runtime, false);
    answer_a_device_change(&mut rig, &runtime, true);
    device_two_is(&runtime, named);
    let (sent, elsewhere) = retry_the_devices(&mut rig, &runtime);
    assert!(!elsewhere && sent.len() == 1, "{sent:?}");
    assert!(sent[0].contains("trusted: true"), "{sent:?}");

    // Both refused: Retry sends both, and the first being taken does not stop the second.
    let (mut rig, runtime) = two_changes(|rig| {
        rename_device(rig, 2, "Attic");
        switch_trusted(rig);
    });
    answer_a_device_change(&mut rig, &runtime, false);
    answer_a_device_change(&mut rig, &runtime, false);
    let (first, _) = retry_the_devices(&mut rig, &runtime);
    device_two_is(&runtime, named);
    let before = runtime.player.borrow().dispatched.len();
    answer_a_device_change(&mut rig, &runtime, true);
    let then = runtime.player.borrow().dispatched[before..].join(" ");
    assert!(first.len() == 1 && first[0].contains("Attic"), "{first:?}");
    assert!(then.contains("SetDeviceTrusted"), "{then}");
}

/// A change of the same thing that was made elsewhere stops Retry, which says so. One of another
/// thing of the device does not.
#[test]
fn retry_is_stopped_only_by_a_change_of_the_same_thing_elsewhere() {
    for (elsewhere_name, stopped) in [(Some("Kitchen"), true), (None, false)] {
        let (mut rig, runtime) = two_changes(|rig| rename_device(rig, 2, "Attic"));
        answer_a_device_change(&mut rig, &runtime, false);
        device_two_is(&runtime, |device| match elsewhere_name {
            Some(name) => device.name = Some(name.into()),
            None => device.trusted = true,
        });
        let (sent, elsewhere) = retry_the_devices(&mut rig, &runtime);
        assert_eq!(elsewhere, stopped, "{elsewhere_name:?}: what the page says");
        assert_eq!(sent.is_empty(), stopped, "{elsewhere_name:?}: {sent:?}");
    }

    // On, taken; off, refused; and off by someone else since: not what the person left.
    let (mut rig, runtime) = two_changes(|rig| {
        switch_trusted(rig);
        switch_trusted(rig);
    });
    answer_a_device_change(&mut rig, &runtime, true);
    device_two_is(&runtime, |device| device.trusted = true);
    answer_a_device_change(&mut rig, &runtime, false);
    device_two_is(&runtime, |device| device.trusted = false);
    let (sent, elsewhere) = retry_the_devices(&mut rig, &runtime);
    assert!(elsewhere && sent.is_empty(), "{sent:?}");
}

/// A refused save gives way to core's value at the next visit to Account.
#[test]
fn a_refused_save_gives_way_on_the_next_visit() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    rig.model.activate(&Section::Input.id()).unwrap();
    rig.model
        .activate("account.described.region_input.input.flip_scroll")
        .unwrap();
    {
        let mut player = runtime.player.borrow_mut();
        player.account.region_input.status = AccountStatus::Failed;
        player.account.region_input.failure = Some(problem(ProblemKind::Control, "nope"));
    }
    runtime.run_jobs();
    rig.model.drain();
    let (text, _) = notice_of(&account_of(&rig)).expect("a status line");
    assert!(text.starts_with("Could not save your input settings. The server did not take"));
    assert!(rig.model.navigate(Route::Home));
    assert!(rig.model.navigate(Route::Account));
    assert!(notice_of(&account_of(&rig)).is_none());
}

#[test]
fn an_accepted_save_says_so_and_gives_way_to_cores_value_at_the_next_publish() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    rig.model.activate(&Section::Input.id()).unwrap();
    rig.model
        .activate("account.described.region_input.input.match_cursor:opt.2")
        .unwrap();
    runtime.player.borrow_mut().account.region_input = ready(region_value());
    runtime.run_jobs();
    rig.model.drain();
    let (text, tone) = notice_of(&account_of(&rig)).expect("a status line");
    assert_eq!(tone, Tone::Ok);
    assert_eq!(text, "Saved. Applies from your next launch.");
    // The publish after the answer carries core's value: the pending change goes.
    let mut state = account_state();
    let mut region = region_value();
    region.input.match_cursor = Some(MatchCursor::Off);
    state.account.region_input = ready(region);
    runtime.publish(state);
    rig.model.tick();
    runtime.publish(account_state());
    rig.model.tick();
    let off = account_of(&rig).card.blocks.iter().any(|b| matches!(b,
        Block::Choice { options, .. } if options.iter().any(|o| o.id == "account.described.region_input.input.match_cursor:opt.2" && o.selected)));
    assert!(!off, "core's value shows once the change has given way");
}

/// An Escape that no control used closes a dialog over Account and never goes back behind it.
#[test]
fn an_unclaimed_escape_closes_an_account_dialog_before_the_page() {
    let store = Store::new();
    let (mut rig, _runtime) = account_rig(&store);
    rig.model.activate(&Section::Devices.id()).unwrap();
    let revoke = account::device_id(uuid::Uuid::from_u128(2), "revoke");
    rig.model.activate(&revoke).unwrap();
    assert!(account_of(&rig).dialog.is_some());
    assert!(rig.model.unclaimed_escape());
    assert!(account_of(&rig).dialog.is_none());
    assert_eq!(rig.model.route(), Route::Account, "the dialog only");
    assert!(rig.model.unclaimed_escape());
    assert_eq!(rig.model.route(), Route::Home);
}

#[test]
fn revoking_another_device_confirms_on_cancel_and_escape_backs_out() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    rig.model.activate(&Section::Devices.id()).unwrap();
    let _ = rig.model.take_focus();
    let revoke = account::device_id(uuid::Uuid::from_u128(2), "revoke");
    rig.model.activate(&revoke).unwrap();
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(account::CONFIRM_CANCEL.into())),
        "a destructive confirmation opens on Cancel"
    );
    // Escape (Back) closes it, focus back on Revoke; nothing was sent.
    assert!(rig.model.go_back());
    assert!(account_of(&rig).dialog.is_none());
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(revoke.clone()))
    );
    assert_eq!(
        rig.model.route(),
        Route::Account,
        "Back closed the dialog only"
    );
    rig.model.activate(&revoke).unwrap();
    rig.model.activate(account::CONFIRM_OK).unwrap();
    runtime.run_jobs();
    rig.model.drain();
    assert!(runtime
        .player
        .borrow()
        .dispatched
        .iter()
        .any(|a| a.starts_with("Account(RevokeDevice")));
    let (text, _) = notice_of(&account_of(&rig)).expect("said");
    assert_eq!(text, "Device revoked.");
}

#[test]
fn back_closes_a_rename_whose_field_was_cleared() {
    let store = Store::new();
    let (mut rig, _runtime) = account_rig(&store);
    rig.model.activate(&Section::Devices.id()).unwrap();
    let rename = account::device_id(uuid::Uuid::from_u128(2), "rename");
    rig.model.activate(&rename).unwrap();
    rig.model.account_field_changed(account::RENAME_FIELD, "");
    let _ = rig.model.take_focus();
    assert!(rig.model.go_back());
    assert!(account_of(&rig).dialog.is_none());
    assert_eq!(rig.model.route(), Route::Account);
    assert_eq!(rig.model.take_focus(), Some(FocusTarget::Element(rename)));
}

/// The rename dialog of device 2 is open, with a controller's keyboard on its field.
fn keyboard_on_the_name(store: &Store) -> (Rig, Rc<ScriptedRuntime>) {
    let (mut rig, runtime) = account_rig(store);
    rig.model.activate(&Section::Devices.id()).unwrap();
    runtime.run_jobs();
    rig.model.drain();
    let rename = account::device_id(uuid::Uuid::from_u128(2), "rename");
    rig.model.activate(&rename).unwrap();
    rig.model.pad_activate(account::RENAME_FIELD).unwrap();
    assert!(rig.model.keyboard_open());
    let _ = rig.model.take_focus();
    (rig, runtime)
}

/// The names that were sent to the server.
fn names_sent(runtime: &ScriptedRuntime) -> Vec<String> {
    runtime.run_jobs();
    let player = runtime.player.borrow();
    let sent = player.dispatched.iter();
    sent.filter(|a| a.contains("RenameDevice"))
        .cloned()
        .collect()
}

/// #451: Done on the on-screen keyboard in the rename field is the dialog's Save, as Return is:
/// the name goes out, the dialog closes, and the focus is back on the button that opened it.
#[test]
fn done_on_the_keyboard_saves_a_devices_new_name() {
    use crate::model::keyboard::Input as Key;
    let store = Store::new();
    let (mut rig, runtime) = keyboard_on_the_name(&store);
    rig.model.keyboard_input(Key::Char('s'));
    rig.model.keyboard_input(Key::Done);
    assert!(!rig.model.keyboard_open());
    assert!(account_of(&rig).dialog.is_none(), "the dialog is closed");
    let rename = account::device_id(uuid::Uuid::from_u128(2), "rename");
    assert_eq!(rig.model.take_focus(), Some(FocusTarget::Element(rename)));
    let sent = names_sent(&runtime);
    assert_eq!(sent.len(), 1, "{sent:?}");
    let typed = format!("{}s", account::device_label(&device(2, false)));
    assert!(sent[0].contains(&typed), "{sent:?}");
}

/// Done on the name that is shown already closes the dialog and sends nothing, as Save does.
#[test]
fn done_on_the_keyboard_sends_no_name_that_is_shown_already() {
    use crate::model::keyboard::Input as Key;
    let store = Store::new();
    let (mut rig, runtime) = keyboard_on_the_name(&store);
    rig.model.keyboard_input(Key::Done);
    assert!(account_of(&rig).dialog.is_none(), "the dialog is closed");
    assert!(names_sent(&runtime).is_empty());
}

/// Done on an empty name sends nothing: the keyboard closes and the dialog stays, with the focus in
/// its field. So does Close with a name typed, which is still in the field then.
#[test]
fn done_on_an_empty_name_and_close_leave_the_rename_dialog_open() {
    use crate::model::keyboard::Input as Key;
    let field = Some(FocusTarget::Element(account::RENAME_FIELD.into()));
    let name = |rig: &Rig| {
        let dialog = account_of(rig).dialog.expect("the dialog is open");
        dialog.field.expect("its field").text
    };
    let store = Store::new();
    let (mut rig, runtime) = keyboard_on_the_name(&store);
    let shown = name(&rig);
    for _ in shown.chars() {
        rig.model.keyboard_input(Key::Back);
    }
    assert_eq!(name(&rig), "");
    rig.model.keyboard_input(Key::Done);
    assert!(!rig.model.keyboard_open());
    assert_eq!(name(&rig), "", "still open");
    assert_eq!(rig.model.take_focus(), field);

    rig.model.pad_activate(account::RENAME_FIELD).unwrap();
    rig.model.keyboard_input(Key::Char('x'));
    rig.model.keyboard_input(Key::Close);
    assert!(!rig.model.keyboard_open());
    assert_eq!(name(&rig), "x", "still open");
    assert_eq!(rig.model.take_focus(), field);
    assert!(names_sent(&runtime).is_empty());
}

#[test]
fn ending_a_live_session_from_my_sessions_confirms_first() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    rig.model.activate(&Section::Sessions.id()).unwrap();
    let end = account::session_id(uuid::Uuid::from_u128(0x5e55), "end");
    rig.model.activate(&end).unwrap();
    let _ = rig.model.take_focus();
    assert!(account_of(&rig).dialog.is_some());
    rig.model.activate(account::CONFIRM_OK).unwrap();
    runtime.run_jobs();
    rig.model.drain();
    assert!(runtime
        .player
        .borrow()
        .dispatched
        .iter()
        .any(|a| a.starts_with("Account(EndSession")));
    let page = account_of(&rig);
    assert!(
        matches!(&page.card.blocks[0], Block::Empty { .. }),
        "the ended session is no longer offered"
    );
    assert_eq!(notice_of(&page).unwrap().0, "Session ended.");
}

/// #106 review: Resume on a My sessions row, cancelled under its loader: back on Account with
/// focus on that row's Resume while the row is still there; once it is gone, on a control drawn.
#[test]
fn cancelling_a_resume_from_my_sessions_returns_to_its_row() {
    for listed in [true, false] {
        let store = Store::new();
        let (mut rig, runtime) = account_rig(&store);
        rig.model.activate(&Section::Sessions.id()).unwrap();
        let resume = account::session_id(uuid::Uuid::from_u128(0x5e55), "resume");
        rig.model.activate(&resume).unwrap();
        rig.model.tick();
        assert!(rig.model.loader_up(), "listed: {listed}");
        if !listed {
            let mut state = account_state();
            state.resumable_sessions = Vec::new();
            runtime.publish_meanwhile(state);
            rig.model.tick();
        }
        let _ = rig.model.take_focus();
        assert!(rig.model.cancel_launch());
        assert_eq!(rig.model.route(), Route::Account, "listed: {listed}");
        let Some(FocusTarget::Element(id)) = rig.model.take_focus() else {
            panic!("focus on a control (listed: {listed})");
        };
        if listed {
            assert_eq!(id, resume);
        } else {
            assert_ne!(id, resume);
        }
        assert!(
            crate::elements::elements(&rig.model.screen())
                .iter()
                .any(|element| element.id == id && element.enabled),
            "{id} is drawn (listed: {listed})"
        );
    }
}

/// The on-screen keyboard open on one of the form's fields when the change is sent (the button
/// behind it): the keyboard goes with the form.
#[test]
fn the_on_screen_keyboard_keeps_nothing_of_a_password_change_that_was_sent() {
    use crate::model::keyboard::Input as Key;
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    rig.model.activate(&Section::Password.id()).unwrap();
    rig.model
        .account_field_changed(account::PASSWORD_NEW, "a-brand-new-password");
    rig.model
        .account_field_changed(account::PASSWORD_CONFIRM, "a-brand-new-password");
    rig.model.pad_activate(account::PASSWORD_CURRENT).unwrap();
    for character in "not-the-password".chars() {
        rig.model.keyboard_input(Key::Char(character));
    }
    assert!(
        rig.model.keyboard_open(),
        "the keyboard is open on the field"
    );
    runtime.player.borrow_mut().account.password_change = PasswordChangeState::Failed {
        reason: PasswordChangeFailure::CurrentPasswordRejected,
        problem: problem(ProblemKind::Authentication, "wrong"),
    };
    let ends = rig.model.form_ends();
    rig.model.activate(account::PASSWORD_SUBMIT).unwrap();
    assert!(
        !rig.model.keyboard_open(),
        "the keyboard outlived what was sent"
    );
    assert!(
        rig.model.form_ends() > ends,
        "the fields' own edits do not end"
    );
    runtime.run_jobs();
    rig.model.drain();
    rig.model.keyboard_input(Key::Char('x'));
    assert!(account_of(&rig).card.blocks.iter().all(|b| match b {
        Block::Field { field, .. } => field.secret.as_ref().unwrap().as_str().is_empty(),
        _ => true,
    }));
}

/// The on-screen keyboard opened on a field while a change is out, and what it typed, go when the
/// answer is in; and a keyboard whose field left the screen (the server ended the sign-in) is
/// dropped by the model itself.
#[test]
fn the_on_screen_keyboard_does_not_outlive_the_password_form() {
    use crate::model::keyboard::Input as Key;
    let secrets_are_empty = |rig: &Rig| {
        account_of(rig).card.blocks.iter().all(|b| match b {
            Block::Field { field, .. } => field.secret.as_ref().unwrap().as_str().is_empty(),
            _ => true,
        })
    };
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    rig.model.activate(&Section::Password.id()).unwrap();
    for id in [
        account::PASSWORD_CURRENT,
        account::PASSWORD_NEW,
        account::PASSWORD_CONFIRM,
    ] {
        rig.model.account_field_changed(id, "a-brand-new-password");
    }
    runtime.player.borrow_mut().account.password_change = PasswordChangeState::Failed {
        reason: PasswordChangeFailure::CurrentPasswordRejected,
        problem: problem(ProblemKind::Authentication, "wrong"),
    };
    rig.model.activate(account::PASSWORD_SUBMIT).unwrap();
    // While the change is out the fields take nothing, so no keyboard opens on them.
    assert!(rig.model.pad_activate(account::PASSWORD_NEW).is_err());
    assert!(rig.model.keyboard.is_none());
    runtime.run_jobs();
    rig.model.drain();
    rig.model.keyboard_input(Key::Char('x'));
    assert!(secrets_are_empty(&rig));

    // Another section is the form left: what was typed goes, the keyboard too.
    rig.model
        .account_field_changed(account::PASSWORD_CURRENT, "typed-then-left");
    rig.model.pad_activate(account::PASSWORD_CURRENT).unwrap();
    let ends = rig.model.form_ends();
    rig.model.activate(&Section::Devices.id()).unwrap();
    assert!(
        rig.model.keyboard.is_none(),
        "the keyboard outlived its section"
    );
    assert!(rig.model.form_ends() > ends);
    rig.model.activate(&Section::Password.id()).unwrap();
    assert!(secrets_are_empty(&rig), "the section kept what was typed");

    // The keyboard is open on a field when the server ends the sign-in: its field is gone.
    rig.model.pad_activate(account::PASSWORD_CURRENT).unwrap();
    rig.model.keyboard_input(Key::Char('k'));
    let ends = rig.model.form_ends();
    runtime.publish(PlayerState::default());
    rig.model.tick();
    assert!(
        rig.model.keyboard.is_none(),
        "the keyboard outlived its screen"
    );
    assert!(rig.model.form_ends() > ends);
}

/// What Account's password fields hold, in the form's order.
fn password_drafts(rig: &Rig) -> [String; 3] {
    let draft = &rig.model.account.password;
    [&draft.current, &draft.new, &draft.confirm].map(|field| field.to_string())
}

/// What shows the page goes away while the app lives on (a browser's page that is left): the
/// form ends where it stands, the on-screen keyboard with it.
#[test]
fn the_password_form_ends_when_what_shows_it_goes_away() {
    let store = Store::new();
    let (mut rig, _runtime) = account_rig(&store);
    rig.model.activate(&Section::Password.id()).unwrap();
    for id in [
        account::PASSWORD_CURRENT,
        account::PASSWORD_NEW,
        account::PASSWORD_CONFIRM,
    ] {
        rig.model.account_field_changed(id, "typed-then-left");
    }
    rig.model.pad_activate(account::PASSWORD_NEW).unwrap();
    assert!(rig.model.keyboard_open());
    let ends = rig.model.form_ends();
    rig.model.end_forms();
    assert_eq!(password_drafts(&rig), ["", "", ""]);
    assert!(
        !rig.model.keyboard_open(),
        "the keyboard goes with the form"
    );
    assert!(rig.model.form_ends() > ends, "the fields' own edits end");
}

/// On a compact width the card is left for the section list: the form ends there, so the same
/// section opened again starts empty.
#[test]
fn the_password_card_left_for_the_list_keeps_nothing() {
    let store = Store::new();
    let (mut rig, _runtime) = account_rig(&store);
    rig.model.set_viewport(402.0, 800.0);
    rig.model.activate(&Section::Password.id()).unwrap();
    assert_eq!(account_of(&rig).layout, account::AccountLayout::Card);
    for id in [
        account::PASSWORD_CURRENT,
        account::PASSWORD_NEW,
        account::PASSWORD_CONFIRM,
    ] {
        rig.model.account_field_changed(id, "typed-then-left");
    }
    rig.model.pad_activate(account::PASSWORD_NEW).unwrap();
    assert!(rig.model.keyboard_open());
    let ends = rig.model.form_ends();

    assert!(rig.model.account_to_list(), "the card is left for the list");
    assert_eq!(password_drafts(&rig), ["", "", ""]);
    assert!(
        !rig.model.keyboard_open(),
        "the keyboard goes with the form"
    );
    assert!(rig.model.form_ends() > ends, "the fields' own edits end");

    rig.model.activate(&Section::Password.id()).unwrap();
    assert_eq!(password_drafts(&rig), ["", "", ""]);
}

/// The page is left for another route, or the server ends the sign-in while the page is open:
/// the form ends each time, and nothing typed into it stays.
#[test]
fn the_password_form_ends_when_the_account_page_is_left() {
    let typed = |rig: &mut Rig| {
        rig.model.activate(&Section::Password.id()).unwrap();
        for id in [
            account::PASSWORD_CURRENT,
            account::PASSWORD_NEW,
            account::PASSWORD_CONFIRM,
        ] {
            rig.model.account_field_changed(id, "typed-then-left");
        }
        rig.model.form_ends()
    };

    // Another route.
    let store = Store::new();
    let (mut rig, _runtime) = account_rig(&store);
    let ends = typed(&mut rig);
    assert!(rig.model.navigate(Route::Home));
    assert_eq!(password_drafts(&rig), ["", "", ""]);
    assert!(rig.model.form_ends() > ends, "the fields' own edits end");

    // The page's address moves to another place (a browser's Back).
    let store = Store::new();
    let (mut rig, _runtime) = account_rig(&store);
    let ends = typed(&mut rig);
    rig.model
        .go_to_place(&crate::model::address::Place::opened(Route::Home));
    assert_eq!(password_drafts(&rig), ["", "", ""]);
    assert!(rig.model.form_ends() > ends, "the fields' own edits end");

    // The server ends the sign-in: the frame goes, with the page on it.
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    let ends = typed(&mut rig);
    runtime.publish(PlayerState::default());
    rig.model.tick();
    assert_eq!(password_drafts(&rig), ["", "", ""]);
    assert!(rig.model.form_ends() > ends, "the fields' own edits end");
}

#[test]
fn a_wrong_current_password_is_said_and_the_fields_are_emptied() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    rig.model.activate(&Section::Password.id()).unwrap();
    rig.model
        .account_field_changed(account::PASSWORD_CURRENT, "not-the-password");
    rig.model
        .account_field_changed(account::PASSWORD_NEW, "a-brand-new-password");
    rig.model
        .account_field_changed(account::PASSWORD_CONFIRM, "a-brand-new-password");
    runtime.player.borrow_mut().account.password_change = PasswordChangeState::Failed {
        reason: PasswordChangeFailure::CurrentPasswordRejected,
        problem: problem(ProblemKind::Authentication, "wrong"),
    };
    rig.model.activate(account::PASSWORD_SUBMIT).unwrap();
    assert!(account_of(&rig).card.blocks.iter().any(|b| matches!(b,
        Block::Buttons { buttons } if buttons[0].label == "Updating…")));
    runtime.run_jobs();
    rig.model.drain();
    let page = account_of(&rig);
    assert!(page.card.blocks.iter().any(
        |b| matches!(b, Block::Note { text, tone: Tone::Error, .. } if text == account::PASSWORD_WRONG)
    ));
    assert!(page.card.blocks.iter().all(|b| match b {
        Block::Field { field, .. } => field.secret.as_ref().unwrap().as_str().is_empty(),
        _ => true,
    }));
    // A mismatch is caught here, with nothing sent.
    rig.model
        .account_field_changed(account::PASSWORD_CURRENT, "x");
    rig.model
        .account_field_changed(account::PASSWORD_NEW, "first-new-password");
    rig.model
        .account_field_changed(account::PASSWORD_CONFIRM, "second-new-password");
    let sent = runtime.jobs.borrow().len();
    rig.model.activate(account::PASSWORD_SUBMIT).unwrap();
    assert_eq!(runtime.jobs.borrow().len(), sent);
    assert!(account_of(&rig)
        .card
        .blocks
        .iter()
        .any(|b| matches!(b, Block::Note { text, .. } if text == account::PASSWORD_MISMATCH)));
}

/// Saves made back to back land in order: the file holds the last, whichever thread wrote.
#[test]
fn back_to_back_preference_saves_keep_the_last() {
    let store = Store::new();
    let (mut rig, _runtime) = account_rig(&store);
    let prefs = crate::model::fixture::MemoryList::default();
    rig.model.set_preferences_store(Box::new(prefs.clone()));
    rig.model.activate(&Section::Appearance.id()).unwrap();
    for _ in 0..5 {
        rig.model
            .activate("account.appearance.theme.light")
            .unwrap();
        rig.model.activate("account.appearance.theme.dark").unwrap();
    }
    rig.model
        .activate("account.appearance.theme.light")
        .unwrap();
    rig.model.flush_local_prefs();
    let (next, written) = rig.model.prefs_seqs().unwrap();
    assert_eq!(written, next, "the newest save is the one written");
    let kept = LocalPrefs::decode(
        &quasar_client_core::storage::ListStore::read(&prefs)
            .unwrap()
            .unwrap(),
    );
    assert_eq!(kept.theme, ThemeChoice::Light);
}

/// A save made once the storage thread takes nothing (quitting) is written at once, and an older
/// save still queued, run after it, does not replace it.
#[test]
fn a_save_at_finish_is_not_overwritten_by_an_older_queued_one() {
    let prefs = crate::model::fixture::MemoryList::default();
    let sink = crate::model::account_ui::PrefsSink::new(std::sync::Arc::new(prefs.clone()));
    sink.write(2, b"newer");
    sink.write(1, b"older");
    assert_eq!(
        quasar_client_core::storage::ListStore::read(&prefs).unwrap(),
        Some(b"newer".to_vec())
    );
    // Through the model: the storage thread closed, the save is made here.
    let store = Store::new();
    let (mut rig, _runtime) = account_rig(&store);
    rig.model.set_preferences_store(Box::new(prefs.clone()));
    rig.model.activate(&Section::Appearance.id()).unwrap();
    rig.model.local.close();
    rig.model
        .activate("account.appearance.theme.light")
        .unwrap();
    let kept = LocalPrefs::decode(
        &quasar_client_core::storage::ListStore::read(&prefs)
            .unwrap()
            .unwrap(),
    );
    assert_eq!(kept.theme, ThemeChoice::Light);
}

/// "Use relays over TCP" is on every form that connects itself, on until turned off, kept on the
/// device and told to core at once. Where nothing plays there is nothing to set.
#[test]
fn the_relay_setting_is_on_every_form_that_connects_itself() {
    use crate::device::Form;
    let shown = |rig: &Rig| {
        account_of(rig)
            .card
            .blocks
            .iter()
            .find_map(|block| match block {
                Block::Switch { switch, .. } if switch.id == account::STREAMING_TCP_RELAYS => {
                    Some(switch.on)
                }
                _ => None,
            })
    };
    for form in Form::ALL {
        let store = Store::new();
        let (mut rig, runtime) = playing_home_rig_on(&store, account_state(), form);
        assert!(rig.model.navigate(Route::Account));
        let prefs = crate::model::fixture::MemoryList::default();
        rig.model.set_preferences_store(Box::new(prefs.clone()));
        rig.model.activate(&Section::Streaming.id()).unwrap();
        let told = || {
            runtime
                .dispatched
                .borrow()
                .iter()
                .filter(|action| action.starts_with("SetTcpRelays"))
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(&rig), Some(true), "{form:?}");
        assert!(told().is_empty(), "core starts from the default");
        rig.model.activate(account::STREAMING_TCP_RELAYS).unwrap();
        assert_eq!(shown(&rig), Some(false), "{form:?}");
        assert_eq!(told(), ["SetTcpRelays(false)"]);
        rig.model.flush_local_prefs();
        let kept = quasar_client_core::storage::ListStore::read(&prefs)
            .unwrap()
            .expect("kept");
        assert!(!LocalPrefs::decode(&kept).tcp_relays, "{form:?}");
        rig.device.decoders.set(Decoders::Nothing);
        assert_eq!(shown(&rig), None, "{form:?}");
    }
}

/// A kept "off" is told to the player of every server this run connects to, from the first one on:
/// core starts from the default.
#[test]
fn a_kept_relay_setting_is_told_to_every_player() {
    for kept in [true, false] {
        let store = Store::new();
        let mut rig = Rig::assembled(
            &store,
            TableReviewer::default().offering(A, 1),
            Form::Mac,
            TEST_LIFECYCLE,
            (true, Decoders::VideoToolbox),
        );
        let prefs = crate::model::fixture::MemoryList::default();
        let bytes = LocalPrefs {
            tcp_relays: kept,
            ..LocalPrefs::default()
        }
        .encode();
        quasar_client_core::storage::ListStore::write(&prefs, &bytes).unwrap();
        rig.model.set_preferences_store(Box::new(prefs));
        rig.add(A);
        rig.model.tick();
        let told = dispatched_with(&rig.runtime(0), "SetTcpRelays");
        let expected: &[&str] = if kept { &[] } else { &["SetTcpRelays(false)"] };
        assert_eq!(told, expected, "{kept}");
    }
}

/// Detailed stats carry how the session is connected, in core's words.
#[test]
fn the_hud_says_how_the_session_is_connected() {
    use quasar_client_core::relay::{IcePath, RelaySummary, RelayTransport, TcpRelaysOff};
    let store = Store::new();
    let (mut rig, runtime) = hud_rig(&store);
    assert!(hud_of(&rig).connection.is_empty());
    let mut state = (*runtime.snapshot().state).clone();
    state.connection.path = Some(IcePath::Relay(Some(RelayTransport::Udp)));
    state.connection.relays = RelaySummary {
        udp: 1,
        skipped: Some(TcpRelaysOff::Setting),
        ..Default::default()
    };
    runtime.publish(state);
    rig.model.tick();
    assert_eq!(
        hud_of(&rig).connection,
        [
            "Connection: relay (UDP)",
            "TCP relays are disabled by your setting"
        ]
    );
}

#[test]
fn the_theme_and_the_ab_swap_are_kept_on_this_mac() {
    let store = Store::new();
    let (mut rig, _runtime) = account_rig(&store);
    let prefs = crate::model::fixture::MemoryList::default();
    rig.model.set_preferences_store(Box::new(prefs.clone()));
    assert_eq!(rig.model.theme_choice(), ThemeChoice::Dark);
    rig.model.activate(&Section::Appearance.id()).unwrap();
    rig.model
        .activate("account.appearance.theme.light")
        .unwrap();
    assert_eq!(rig.model.theme_choice(), ThemeChoice::Light);
    // The text size (council round 1, design language §6): Match system follows macOS's body
    // size within 100–135 %; a picked size is its own.
    assert_eq!(rig.model.text_scale(1.0), 1.0);
    assert_eq!(rig.model.text_scale(1.2), 1.2);
    assert_eq!(rig.model.text_scale(3.0), 1.35);
    rig.model
        .activate("account.appearance.text.largest")
        .unwrap();
    assert_eq!(rig.model.text_scale(1.0), 1.35);
    assert!(account_of(&rig).card.blocks.iter().any(|b| matches!(b,
        Block::Choice { options, .. } if options.iter().any(|o| o.id == "account.appearance.text.largest" && o.selected))));
    rig.model.activate(&Section::Input.id()).unwrap();
    rig.model.activate(account::INPUT_SWAP_AB).unwrap();
    // Stream quality's "Launch in full screen" (U11): on until turned off, kept on the device.
    // This rig is an iPhone, which draws no such switch (always full screen): View's item
    // turns it off here as the switch does on the Mac.
    assert!(rig.model.launch_fullscreen());
    rig.model.activate(&Section::Streaming.id()).unwrap();
    assert!(rig.model.activate(account::STREAMING_FULLSCREEN).is_err());
    rig.model.toggle_launch_fullscreen();
    assert!(!rig.model.launch_fullscreen());
    rig.model.flush_local_prefs();
    let kept = LocalPrefs::decode(
        &quasar_client_core::storage::ListStore::read(&prefs)
            .unwrap()
            .unwrap(),
    );
    assert_eq!(
        kept,
        LocalPrefs {
            theme: ThemeChoice::Light,
            text_size: account::TextSize::Largest,
            swap_ab: true,
            launch_fullscreen: false,
            tcp_relays: true,
            window: None,
            audio_output: None,
            touch: Default::default(),
        }
    );
    // A new model reads them back.
    let (mut again, _) = account_rig(&Store::new());
    again.model.set_preferences_store(Box::new(prefs));
    assert_eq!(again.model.theme_choice(), ThemeChoice::Light);
    assert_eq!(again.model.text_scale(1.0), 1.35);
    assert!(!again.model.launch_fullscreen());
}

#[test]
fn a_picker_opens_on_the_current_value_and_a_pick_saves_it() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    const TZ: &str = "account.described.region_input.region.timezone";
    rig.model.activate(&Section::Region.id()).unwrap();
    let _ = rig.model.take_focus();
    rig.model.activate(TZ).unwrap();
    let dialog = account_of(&rig).dialog.expect("the zone list");
    let current = dialog
        .list
        .iter()
        .find(|o| o.selected)
        .expect("one current");
    assert!(current.label.contains("Europe/London"));
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(current.id.clone()))
    );
    // The first row is the install default: the setting is cleared.
    rig.model.activate(&account::pick_id(0)).unwrap();
    assert!(account_of(&rig).dialog.is_none());
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(TZ.into()))
    );
    runtime.run_jobs();
    assert!(runtime
        .player
        .borrow()
        .dispatched
        .iter()
        .any(|a| a.contains("UpdateRegionInput") && a.contains("timezone: Some(Clear)")));
}

// --- the account epoch -------------------------------------------------------------------------

/// The fake runtime's sign-outs so far.
fn sign_outs(rig: &Rig) -> usize {
    rig.log
        .borrow()
        .iter()
        .filter(|line| line.ends_with(".sign_out"))
        .count()
}

/// `rig` with a save, a revoke and a password change out, Light picked, the A/B swap on.
fn with_answers_out(rig: &mut Rig, runtime: &ScriptedRuntime) {
    rig.model.activate(&Section::Appearance.id()).unwrap();
    rig.model
        .activate("account.appearance.theme.light")
        .unwrap();
    rig.model.activate(&Section::Input.id()).unwrap();
    rig.model.activate(account::INPUT_SWAP_AB).unwrap();
    rig.model
        .activate("account.described.region_input.input.match_cursor:opt.2")
        .unwrap();
    rig.model.activate(&Section::Devices.id()).unwrap();
    rig.model
        .activate(&account::device_id(uuid::Uuid::from_u128(2), "revoke"))
        .unwrap();
    rig.model.activate(account::CONFIRM_OK).unwrap();
    rig.model.activate(&Section::Password.id()).unwrap();
    rig.model
        .account_field_changed(account::PASSWORD_CURRENT, "the-old-password");
    rig.model
        .account_field_changed(account::PASSWORD_NEW, "a-brand-new-password");
    rig.model
        .account_field_changed(account::PASSWORD_CONFIRM, "a-brand-new-password");
    runtime.player.borrow_mut().account.password_change = PasswordChangeState::Changed;
    rig.model.activate(account::PASSWORD_SUBMIT).unwrap();
    let ui = &rig.model.account;
    assert!(!ui.pending.is_empty() && ui.revoking.is_some() && ui.password.busy.is_some());
}

/// Nothing of the last sign-in's page is left but this Mac's preferences.
fn assert_fresh(rig: &Rig) {
    let ui = &rig.model.account;
    assert_eq!(ui.section, Section::Profile);
    assert!(ui.dialog.is_none() && ui.opener.is_none());
    assert!(ui.pending.is_empty(), "{:?}", ui.pending);
    assert!(ui.notices.is_empty(), "{:?}", ui.notices);
    assert_eq!(ui.seq, 0);
    assert!(ui.stream_pick.is_none() && ui.ending.is_empty() && ui.revoking.is_none());
    assert!(ui.password.busy.is_none() && ui.password.error.is_none());
    assert!(ui.password.current.is_empty() && ui.password.new.is_empty());
    assert!(ui.password.confirm.is_empty());
    assert_eq!(
        rig.model.theme_choice(),
        ThemeChoice::Light,
        "the theme survives"
    );
    assert!(rig.model.ui_pad.swap_ab, "the A/B swap survives");
}

#[test]
fn answers_out_at_a_sign_out_are_dropped_and_the_page_starts_afresh() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    with_answers_out(&mut rig, &runtime);
    let epoch = rig.model.account.epoch;
    rig.model.sign_out();
    assert!(
        rig.model.account.epoch > epoch,
        "the account epoch moves on"
    );
    assert_fresh(&rig);
    // The save, the revoke and the password change answer now: none of them acts.
    runtime.run_jobs();
    rig.model.drain();
    assert_fresh(&rig);
    assert_eq!(
        sign_outs(&rig),
        1,
        "the late password change signed nothing out"
    );
}

#[test]
fn answers_out_at_a_server_change_are_dropped() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    with_answers_out(&mut rig, &runtime);
    let epoch = rig.model.account.epoch;
    rig.model.change_server();
    assert!(rig.model.account.epoch > epoch);
    assert_fresh(&rig);
    // Even an answer from a worker that still ran is about the old account.
    let answer = crate::model::account_ui::AccountAnswer::Revoked {
        device: uuid::Uuid::from_u128(2),
        error: None,
    };
    rig.model
        .handle(crate::model::Event::Account { epoch, answer });
    assert_fresh(&rig);
}

#[test]
fn a_late_password_change_does_not_sign_out_the_next_sign_in() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    with_answers_out(&mut rig, &runtime);
    // Signed out (the avatar menu) while the change is out, then signed in again.
    rig.model.sign_out();
    runtime.publish(PlayerState::default());
    rig.model.tick();
    rig.sign_in();
    let epoch = rig.model.account.epoch;
    runtime.run_jobs();
    runtime.publish(account_state());
    rig.model.tick();
    assert_eq!(rig.model.account.epoch, epoch);
    assert_eq!(sign_outs(&rig), 1, "only the person's own sign-out");
    assert!(
        matches!(rig.screen(), Screen::Frame(_)),
        "still signed in: {:?}",
        rig.screen()
    );
    assert!(rig.model.navigate(Route::Account));
    assert_fresh(&rig);
    // The new sign-in's page works as the first did.
    rig.model.activate(&Section::Input.id()).unwrap();
    rig.model
        .activate("account.described.region_input.input.match_cursor:opt.2")
        .unwrap();
    assert_eq!(rig.model.account.pending.len(), 1);
    assert_eq!(rig.model.account.pending[0].seq, 1);
}

// --- the password draft ------------------------------------------------------------------------

/// Type into the three password fields (and leave an error said under them).
fn type_passwords(rig: &mut Rig) {
    rig.model
        .account_field_changed(account::PASSWORD_CURRENT, "the-old-password");
    rig.model
        .account_field_changed(account::PASSWORD_NEW, "a-brand-new-password");
    rig.model
        .account_field_changed(account::PASSWORD_CONFIRM, "a-brand-new-password");
    rig.model.account.password.error = Some(account::PASSWORD_MISMATCH.to_owned());
    let draft = &rig.model.account.password;
    assert!(!draft.current.is_empty() && !draft.new.is_empty() && !draft.confirm.is_empty());
}

fn assert_draft_empty(rig: &Rig, path: &str) {
    let draft = &rig.model.account.password;
    assert!(
        draft.current.is_empty() && draft.new.is_empty() && draft.confirm.is_empty(),
        "{path}: the fields kept what was typed"
    );
    assert!(draft.error.is_none(), "{path}: the error stayed");
}

#[test]
fn a_keystroke_replaces_the_field_in_place() {
    let mut draft = account::PasswordDraft::default();
    account::PasswordDraft::set(&mut draft.current, "a-long-first-password");
    let buffer = draft.current.as_ptr();
    account::PasswordDraft::set(&mut draft.current, "short");
    assert_eq!(draft.current.as_str(), "short");
    assert_eq!(draft.current.as_ptr(), buffer, "the same (wiped) buffer");
    draft.clear();
    assert!(draft.current.is_empty());
}

#[test]
fn the_password_fields_are_emptied_on_entering_account() {
    let store = Store::new();
    let (mut rig, _runtime) = account_rig(&store);
    rig.model.activate(&Section::Password.id()).unwrap();
    type_passwords(&mut rig);
    rig.model.account_enter();
    assert_draft_empty(&rig, "entering");
}

#[test]
fn the_password_fields_are_emptied_on_leaving_account() {
    use crate::model::library::PaletteCommand;
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);

    // Another route (a nav item, ⌘1…⌘4).
    rig.model.activate(&Section::Password.id()).unwrap();
    type_passwords(&mut rig);
    assert!(rig.model.navigate(Route::Library));
    assert_draft_empty(&rig, "a route change");

    // Back (Escape, B).
    assert!(rig.model.navigate(Route::Account));
    type_passwords(&mut rig);
    assert!(rig.model.go_back());
    assert_ne!(rig.model.route(), Route::Account);
    assert_draft_empty(&rig, "back");

    // The palette.
    assert!(rig.model.navigate(Route::Account));
    type_passwords(&mut rig);
    rig.model.palette_command(PaletteCommand::Toggle);
    rig.model.palette_query_changed("orbit");
    rig.model.palette_command(PaletteCommand::Run);
    assert_eq!(rig.model.route(), Route::Game(uuid::Uuid::from_u128(2)));
    assert_draft_empty(&rig, "the palette");

    // A session starting takes the frame away.
    assert!(rig.model.navigate(Route::Account));
    type_passwords(&mut rig);
    let mut state = account_state();
    state.session = playing().session;
    runtime.publish(state);
    rig.model.tick();
    assert!(!matches!(rig.screen(), Screen::Frame(_)));
    assert_draft_empty(&rig, "a session starting");
}

#[test]
fn the_password_fields_are_emptied_on_signing_out() {
    let store = Store::new();
    let (mut rig, _runtime) = account_rig(&store);
    rig.model.activate(&Section::Password.id()).unwrap();
    type_passwords(&mut rig);
    rig.model.sign_out();
    assert_draft_empty(&rig, "signing out");
}

#[test]
fn signing_out_of_this_mac_from_its_card_confirms_then_signs_out() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    rig.model.activate(&Section::Devices.id()).unwrap();
    let _ = rig.model.take_focus();
    let here = account::device_id(uuid::Uuid::from_u128(1), "sign-out");
    rig.model.activate(&here).unwrap();
    assert_eq!(
        account_of(&rig).dialog.map(|d| d.title),
        Some(account::sign_out_here(rig.model.form()))
    );
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(account::CONFIRM_CANCEL.into()))
    );
    assert_eq!(sign_outs(&rig), 0, "nothing until it is confirmed");
    rig.model.activate(account::CONFIRM_OK).unwrap();
    assert_eq!(sign_outs(&rig), 1);
    runtime.run_jobs();
    assert!(
        !runtime
            .player
            .borrow()
            .dispatched
            .iter()
            .any(|a| a.starts_with("Account(RevokeDevice")),
        "this device is never revoked"
    );
}

/// A controller's A on an Account password field opens the on-screen keyboard on what was typed
/// there from the keyboard, and the next key adds to it (review, PR #385: it opened on "", so the
/// first key wiped the field).
#[test]
fn the_on_screen_keyboard_opens_on_what_the_password_fields_hold() {
    use crate::model::keyboard::Input;
    let store = Store::new();
    let (mut rig, _runtime) = account_rig(&store);
    rig.model.activate(&Section::Password.id()).unwrap();
    for (id, typed) in [
        (account::PASSWORD_CURRENT, "made-up-old"),
        (account::PASSWORD_NEW, "made-up-new-12"),
        (account::PASSWORD_CONFIRM, "made-up-new-12"),
    ] {
        rig.model.account_field_changed(id, typed);
        rig.model.pad_activate(id).unwrap();
        let view = rig.model.keyboard_view().expect("open on the field");
        assert_eq!((view.field.as_str(), view.length), (id, typed.len()));
        rig.model.keyboard_input(Input::Char('x'));
        let draft = &rig.model.account.password;
        let held = match id {
            account::PASSWORD_CURRENT => draft.current.to_string(),
            account::PASSWORD_NEW => draft.new.to_string(),
            _ => draft.confirm.to_string(),
        };
        assert_eq!(
            held,
            format!("{typed}x"),
            "{id}: preserved, then typed onto"
        );
        rig.model.keyboard_input(Input::Close);
        assert!(!rig.model.keyboard_open());
    }
}

/// Refuse the Input section's flip-scroll change with `problem`; the page then shows the refusal.
fn refuse_flip(rig: &mut Rig, runtime: &ScriptedRuntime, problem: PlayerProblem) {
    rig.model.activate(&Section::Input.id()).unwrap();
    rig.model
        .activate("account.described.region_input.input.flip_scroll")
        .unwrap();
    {
        let mut player = runtime.player.borrow_mut();
        // Core keeps the value it has when a change of it is refused.
        player.account.region_input.value = Some(region_value());
        player.account.region_input.status = AccountStatus::Failed;
        player.account.region_input.failure = Some(problem);
    }
    runtime.run_jobs();
    rig.model.drain();
}

fn updates_sent(runtime: &ScriptedRuntime) -> usize {
    let player = runtime.player.borrow();
    let sent = player.dispatched.iter();
    sent.filter(|a| a.contains("UpdateRegionInput")).count()
}

/// Retry reads the server's value again first: changed since the attempt (here, another device
/// set the timezone), nothing is sent, the attempt gives way to the current value and the line
/// says why. A second press while a Retry is out sends nothing; the focus Retry hands over is a
/// control on the page.
#[test]
fn a_retry_over_a_changed_value_sends_nothing_and_shows_the_current_one() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    refuse_flip(
        &mut rig,
        &runtime,
        PlayerProblem {
            retryable: true,
            ..problem(ProblemKind::Control, "server error 500 (internal)")
        },
    );
    let sent = updates_sent(&runtime);
    let mut moved = region_value();
    moved.region.timezone = Some("Europe/Paris".into());
    runtime.player.borrow_mut().account.region_input = ready(moved);
    let retry = account::save_retry_id(Section::Input);
    rig.model.activate(&retry).unwrap();
    let Some(FocusTarget::Element(focus)) = rig.model.take_focus() else {
        panic!("Retry names a focus target");
    };
    assert!(
        crate::elements::elements(&rig.screen())
            .iter()
            .any(|e| e.id == focus),
        "{focus} is on the page"
    );
    assert!(rig.model.activate(&retry).is_err(), "no double submit");
    runtime.run_jobs();
    rig.model.drain();
    assert_eq!(
        updates_sent(&runtime),
        sent,
        "the old choice was not sent again"
    );
    let page = account_of(&rig);
    assert!(page.card.blocks.iter().any(|b| matches!(b,
        Block::Note { text, tone: Tone::Warn, live: true } if text == crate::model::account_ui::CHANGED_ELSEWHERE)));
    let on = page.card.blocks.iter().find_map(|b| match b {
        Block::Switch { switch, .. }
            if switch.id == "account.described.region_input.input.flip_scroll" =>
        {
            Some(switch.on)
        }
        _ => None,
    });
    assert_eq!(on, Some(false), "the attempt gave way");
}

/// A refusal a Retry cannot cure (a dead sign-in) offers Details only.
#[test]
fn a_refusal_for_a_dead_sign_in_offers_no_retry() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    refuse_flip(
        &mut rig,
        &runtime,
        problem(ProblemKind::Authentication, "401 unauthorized"),
    );
    let ids: Vec<String> = account_of(&rig)
        .card
        .blocks
        .iter()
        .flat_map(|b| b.controls())
        .map(|c| c.id)
        .collect();
    let retry = account::save_retry_id(Section::Input);
    assert!(!ids.contains(&retry));
    assert!(ids.contains(&account::save_details_id(Section::Input)));
    assert!(rig.model.activate(&retry).is_err());
}

/// Only status lines are announced: Saving…, a save's answer, a refusal. The section's idle line
/// and every hint are plain text, and so is a refusal's Details.
#[test]
fn only_status_lines_are_live() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    rig.model.activate(&Section::Input.id()).unwrap();
    let live = |rig: &Rig| -> Vec<String> {
        account_of(rig)
            .card
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Note {
                    text, live: true, ..
                } => Some(text.clone()),
                _ => None,
            })
            .collect()
    };
    assert!(live(&rig).is_empty(), "idle: {:?}", live(&rig));
    rig.model
        .activate("account.described.region_input.input.flip_scroll")
        .unwrap();
    assert_eq!(live(&rig), ["Saving…"]);
    {
        let mut player = runtime.player.borrow_mut();
        player.account.region_input.status = AccountStatus::Failed;
        player.account.region_input.failure = Some(problem(ProblemKind::Control, "nope"));
    }
    runtime.run_jobs();
    rig.model.drain();
    rig.model
        .activate(&account::save_details_id(Section::Input))
        .unwrap();
    let said = live(&rig);
    assert_eq!(said.len(), 1, "the refusal, not its Details: {said:?}");
    assert!(said[0].starts_with("Could not save your input settings."));
}

/// The cards name the device by its form: nothing off the Mac is called a Mac.
#[test]
fn the_cards_name_the_device_by_its_form() {
    use crate::device::Form;
    assert_eq!(
        Section::Appearance.sub_line(Form::Mac),
        "How Photon looks on this Mac."
    );
    for form in [Form::Desktop, Form::Phone, Form::Pad, Form::Tv] {
        for words in [
            Section::Appearance.sub_line(form),
            Section::Audio.sub_line(form),
            account::sign_out_here(form).as_str(),
        ] {
            assert!(!words.contains("Mac"), "{form:?}: {words}");
            assert!(words.contains(form.noun()), "{form:?}: {words}");
        }
    }
}

/// The desktop-only settings stay on the desktop, and the copy names each form's own system:
/// no "Launch in full screen" or Couch mode on an iPhone, an iPad or an Apple TV, no Output
/// picker where the platform routes the sound itself, and no "macOS" off the Mac.
#[test]
fn desktop_settings_and_macos_words_stay_on_the_desktop() {
    use crate::device::Form;
    let state = signed_in();
    let card = |section: Section, form: Form, audio: account::AudioInput| -> String {
        let ui = AccountUi {
            section,
            ..AccountUi::default()
        };
        let page = account_page(&AccountInput {
            account: &state.account,
            profiles: &state.profiles,
            library: &state.library,
            sessions: Vec::new(),
            ui: &ui,
            hud: HudPrefs::default(),
            hud_notice: None,
            swap_ab: false,
            launch_fullscreen: true,
            tcp_relays: Some(true),
            form,
            couch: false,
            home_couch: true,
            now_ms: 0,
            stream_live: false,
            can_resume: true,
            email: "alex@example.com".into(),
            audio,
        });
        format!("{:?}", page.card.blocks)
    };
    let mac_audio = || account::AudioInput {
        can_capture: true,
        picks_output: true,
        ..account::AudioInput::default()
    };
    // The Mac keeps all of it.
    assert!(
        card(Section::Streaming, Form::Mac, mac_audio()).contains(account::STREAMING_FULLSCREEN)
    );
    assert!(card(Section::Appearance, Form::Mac, mac_audio()).contains(account::APPEARANCE_COUCH));
    let audio = card(Section::Audio, Form::Mac, mac_audio());
    assert!(
        audio.contains(account::AUDIO_OUTPUT) && audio.contains("macOS asks"),
        "{audio}"
    );
    for form in [Form::Phone, Form::Pad, Form::Tv] {
        let streaming = card(Section::Streaming, form, account::AudioInput::default());
        assert!(
            !streaming.contains(account::STREAMING_FULLSCREEN),
            "{form:?}"
        );
        let appearance = card(Section::Appearance, form, account::AudioInput::default());
        assert!(!appearance.contains(account::APPEARANCE_COUCH), "{form:?}");
        // iOS and tvOS: no capture, the system routes the sound (`NoAudio`).
        let audio = card(Section::Audio, form, account::AudioInput::default());
        assert!(!audio.contains(account::AUDIO_OUTPUT), "{form:?}: {audio}");
        for words in [&streaming, &appearance, &audio] {
            assert!(!words.contains("macOS"), "{form:?}: {words}");
        }
    }
    assert!(
        card(Section::Audio, Form::Phone, account::AudioInput::default())
            .contains("iOS's Control Center")
    );
    assert!(card(
        Section::Appearance,
        Form::Pad,
        account::AudioInput::default()
    )
    .contains("follows iPadOS's appearance"));
}

// --- the layout by width and fold ----------------------------------------------------------------

/// Below `account-split-min-w` the list and the card take turns; at or above it (every desktop
/// window, an iPad, an iPhone Duo's inner display) they sit side by side; before a width is known,
/// side by side.
#[test]
fn a_compact_width_takes_the_list_then_the_card_and_a_regular_one_both() {
    use crate::model::account::{account_layout, AccountLayout};
    use crate::model::touch::Posture;
    let min = f64::from(crate::design::tokens::ACCOUNT_SPLIT_MIN_W);
    for (width, drilled, want) in [
        (Some(402.0), false, AccountLayout::List),
        (Some(402.0), true, AccountLayout::Card),
        (Some(466.0), false, AccountLayout::List),
        (Some(min - 1.0), true, AccountLayout::Card),
        (Some(min), false, AccountLayout::Split),
        (Some(669.0), true, AccountLayout::Split),
        (Some(1120.0), true, AccountLayout::Split),
        (None, true, AccountLayout::Split),
    ] {
        assert_eq!(
            account_layout(width, Posture::Flat, drilled),
            want,
            "{width:?}"
        );
    }
}

/// Half folded, the list and the card each take a side of the band whatever the width: book-wise
/// the list leads and the card trails; on a table the card is above and the list below. A band
/// that is not one (empty, or at the window's edge) is no fold.
#[test]
fn half_folded_the_list_and_the_card_keep_off_the_fold_band() {
    use crate::model::account::{account_layout, AccountLayout};
    use crate::model::touch::Posture;
    let across = Posture::HalfFolded {
        fold_top: 455.0,
        fold_bottom: 495.0,
    };
    let upright = Posture::FoldedUpright {
        fold_left: 455.5,
        fold_right: 495.5,
    };
    for width in [Some(466.0), Some(951.0)] {
        for drilled in [false, true] {
            assert_eq!(
                account_layout(width, across, drilled),
                AccountLayout::Across {
                    fold_top: 455.0,
                    fold_bottom: 495.0
                }
            );
            assert_eq!(
                account_layout(width, upright, drilled),
                AccountLayout::Beside {
                    fold_left: 455.5,
                    fold_right: 495.5
                }
            );
        }
    }
    let empty = Posture::HalfFolded {
        fold_top: 300.0,
        fold_bottom: 300.0,
    };
    assert_eq!(
        account_layout(Some(951.0), empty, false),
        AccountLayout::Split
    );
    // The page reads a fold by the strip's and the touch layer's rule (`Posture::upright_band`):
    // a band with no width, or at the leading edge, is no fold to either.
    for (fold_left, fold_right) in [(300.0, 300.0), (0.0, 40.0)] {
        let upright = Posture::FoldedUpright {
            fold_left,
            fold_right,
        };
        assert_eq!(upright.upright_band(), None);
        assert_eq!(
            account_layout(Some(951.0), upright, false),
            AccountLayout::Split
        );
    }
    assert_eq!(upright.upright_band(), Some((455.5, 495.5)));
    assert_eq!(across.across_band(), Some((455.0, 495.0)));
    assert!(account_layout(Some(951.0), across, false).folded());
    assert!(!AccountLayout::List.shows_card() && AccountLayout::List.shows_sections());
    assert!(AccountLayout::Card.shows_card() && !AccountLayout::Card.shows_sections());
}

/// On a compact width a visit opens on the section list; a row opens its card (focus in it), the
/// card's Back and the model's Back (Escape, B) return to the list with the row focused, and the
/// next Back leaves nothing more to close on the page. Widened, the same choice is side by side.
#[test]
fn a_compact_account_drills_into_a_section_and_back() {
    use crate::model::account::{AccountLayout, ACCOUNT_BACK};
    let store = Store::new();
    let (mut rig, _runtime) = account_rig(&store);
    rig.model.set_viewport(402.0, 874.0);
    let page = account_of(&rig);
    assert_eq!(page.layout, AccountLayout::List);
    let ids: Vec<String> = crate::elements::account_elements(&page)
        .into_iter()
        .map(|element| element.id)
        .collect();
    assert!(ids.contains(&Section::Devices.id()));
    assert!(!ids.iter().any(|id| id == ACCOUNT_BACK));

    rig.model.activate(&Section::Devices.id()).unwrap();
    let page = account_of(&rig);
    assert_eq!(page.layout, AccountLayout::Card);
    assert_eq!(page.selected, Section::Devices);
    let ids: Vec<String> = crate::elements::account_elements(&page)
        .into_iter()
        .map(|element| element.id)
        .collect();
    assert_eq!(ids.first().map(String::as_str), Some(ACCOUNT_BACK));
    assert!(!ids.contains(&Section::Profile.id()));

    rig.model.activate(ACCOUNT_BACK).unwrap();
    assert_eq!(account_of(&rig).layout, AccountLayout::List);
    assert_eq!(
        rig.model.take_focus(),
        Some(FocusTarget::Element(Section::Devices.id()))
    );
    assert!(rig.model.activate(ACCOUNT_BACK).is_err());

    rig.model.activate(&Section::Region.id()).unwrap();
    assert!(rig.model.go_back(), "Back closes the card");
    assert_eq!(account_of(&rig).layout, AccountLayout::List);
    assert_eq!(rig.model.route(), Route::Account);

    rig.model.activate(&Section::Region.id()).unwrap();
    rig.model.set_viewport(1120.0, 700.0);
    let page = account_of(&rig);
    assert_eq!(page.layout, AccountLayout::Split);
    assert_eq!(page.selected, Section::Region);
}

/// The split's minimum is in token points: an iPad's layout scale (1.13) makes a 640-point
/// window 566 token points wide, so its list and card take turns; 700 points (619) sit side by
/// side.
#[test]
fn an_ipads_account_split_reads_its_width_in_token_points() {
    use crate::device::Form;
    use crate::model::account::AccountLayout;
    let store = Store::new();
    let mut rig = Rig::new_with(&store, TableReviewer::default().offering(A, 1), Form::Pad);
    rig.add(A);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    assert!(rig.model.navigate(Route::Account));
    rig.model.set_viewport(640.0, 900.0);
    assert_eq!(account_of(&rig).layout, AccountLayout::List);
    rig.model.set_viewport(700.0, 900.0);
    assert_eq!(account_of(&rig).layout, AccountLayout::Split);
}

#[path = "account_described_tests.rs"]
mod described;

/// A changed password signs out, and the shell is told of that sign-out once: after the server's
/// answer, not at the press ([`AppModel::on_sign_out`]).
#[test]
fn a_changed_password_tells_of_its_sign_out_once_after_the_answer() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    let told = Rc::new(Cell::new(0));
    let seen = Rc::clone(&told);
    rig.model.on_sign_out(move |_| seen.set(seen.get() + 1));
    rig.model.activate(&Section::Password.id()).unwrap();
    rig.model
        .account_field_changed(account::PASSWORD_CURRENT, "the-old-password");
    rig.model
        .account_field_changed(account::PASSWORD_NEW, "a-brand-new-password");
    rig.model
        .account_field_changed(account::PASSWORD_CONFIRM, "a-brand-new-password");
    runtime.player.borrow_mut().account.password_change = PasswordChangeState::Changed;
    rig.model.activate(account::PASSWORD_SUBMIT).unwrap();
    assert_eq!(told.get(), 0, "at the press, the server has not answered");
    runtime.run_jobs();
    rig.model.drain();
    assert_eq!(told.get(), 1, "after the server's yes, and once");
}

/// A wrong current password is no sign-out: nobody is told of one.
#[test]
fn a_wrong_current_password_tells_of_no_sign_out() {
    let store = Store::new();
    let (mut rig, runtime) = account_rig(&store);
    let told = Rc::new(Cell::new(0));
    let seen = Rc::clone(&told);
    rig.model.on_sign_out(move |_| seen.set(seen.get() + 1));
    rig.model.activate(&Section::Password.id()).unwrap();
    rig.model
        .account_field_changed(account::PASSWORD_CURRENT, "not-the-password");
    rig.model
        .account_field_changed(account::PASSWORD_NEW, "a-brand-new-password");
    rig.model
        .account_field_changed(account::PASSWORD_CONFIRM, "a-brand-new-password");
    runtime.player.borrow_mut().account.password_change = PasswordChangeState::Failed {
        reason: PasswordChangeFailure::CurrentPasswordRejected,
        problem: problem(ProblemKind::Authentication, "wrong"),
    };
    rig.model.activate(account::PASSWORD_SUBMIT).unwrap();
    runtime.run_jobs();
    rig.model.drain();
    assert_eq!(told.get(), 0);
}
