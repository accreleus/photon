//! The generic settings-group host (#17): server-described groups on the Account page, read
//! against the fixture descriptors core's own tests use.

use super::*;
use quasar_client_core::player::{DescribedSettings, SettingsDescriptor};

fn fixture(name: &str) -> serde_json::Value {
    let text = match name {
        "region_input" => {
            include_str!("../../../../core/testdata/settings_descriptor/region_input.json")
        }
        "unknowns" => include_str!("../../../../core/testdata/settings_descriptor/unknowns.json"),
        _ => unreachable!("no fixture {name}"),
    };
    serde_json::from_str(text).unwrap()
}

fn described(name: &str) -> DescribedSettings {
    DescribedSettings::Described(SettingsDescriptor::parse(&fixture(name)).unwrap())
}

fn state_with(descriptor: AccountResource<DescribedSettings>) -> PlayerState {
    let mut state = account_state();
    state.account.settings_descriptor = descriptor;
    state
}

fn card(state: &PlayerState, section: Section) -> account::Account {
    let ui = AccountUi {
        section,
        ..AccountUi::default()
    };
    page_for(&ui, state)
}

const TZ: &str = "account.described.region_input.region.timezone";
const LANGUAGE: &str = "account.described.region_input.region.language";
const MATCH: &str = "account.described.region_input.input.match_cursor";
const SENSITIVITY: &str = "account.described.region_input.input.mouse_sensitivity";
const RAW: &str = "account.described.region_input.input.raw_mouse";
const FLIP_SCROLL: &str = "account.described.region_input.input.flip_scroll";
const NINTENDO: &str = "account.described.region_input.input.nintendo_layout";
const FORMAT: &str = "account.described.region_input.region.region_format";

#[test]
fn a_known_group_replaces_the_default_fields_it_describes_through_the_same_renderer() {
    let state = state_with(ready(described("region_input")));
    let region = card(&state, Section::Region).card_ids();
    assert_eq!(
        region,
        vec![TZ.to_owned(), LANGUAGE.into(), FORMAT.into()],
        "server-described fields first, then default-descriptor fields omitted by the server"
    );
    let input = card(&state, Section::Input);
    let ids = input.card_ids();
    for described_id in [
        format!("{MATCH}:opt.0"),
        format!("{SENSITIVITY}:down"),
        format!("{SENSITIVITY}:up"),
        RAW.to_owned(),
        FLIP_SCROLL.to_owned(),
        NINTENDO.to_owned(),
        account::INPUT_SWAP_AB.to_owned(),
    ] {
        assert!(ids.contains(&described_id), "{described_id}");
    }
    // The described choice draws the server's labels; the value comes from the typed resource.
    let choice = input
        .card
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Choice { label, options, .. } if label == "Match cursor speed" => Some(options),
            _ => None,
        })
        .expect("the described choice");
    let labels: Vec<_> = choice
        .iter()
        .map(|o| (o.label.as_str(), o.selected))
        .collect();
    assert_eq!(
        labels,
        vec![("Automatic", true), ("On", false), ("Off", false)]
    );
    // The language has no options: the client's own list names the install default.
    let language = card(&state, Section::Region)
        .card
        .blocks
        .into_iter()
        .find_map(|b| match b {
            Block::Picker { id, value, .. } if id == LANGUAGE => Some(value),
            _ => None,
        })
        .unwrap();
    assert_eq!(language, "Install default (English (US))");
}

#[test]
fn an_unknown_group_is_hosted_after_the_known_ones() {
    let state = state_with(ready(described("unknowns")));
    let input = card(&state, Section::Input);
    let kickers: Vec<_> = input
        .card
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Kicker { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        kickers,
        vec!["Gamepad", "Accessibility"],
        "the card's own group first under the card's title (#41), the unknown one after the \
         card's own controls"
    );
    let ids = input.card_ids();
    let swap = ids
        .iter()
        .position(|id| id == account::INPUT_SWAP_AB)
        .unwrap();
    let nintendo = ids.iter().position(|id| id == NINTENDO).unwrap();
    assert!(nintendo > swap);
    // Read-only: drawn, never pressable.
    let switch = input
        .card
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Switch { switch, .. } if switch.id == NINTENDO => Some(switch.clone()),
            _ => None,
        })
        .unwrap();
    assert!(!switch.enabled);
    // The region format is described in that group, so the Region card drops it from the defaults.
    let region = card(&state, Section::Region).card_ids();
    assert_eq!(region, vec![TZ.to_owned(), LANGUAGE.into()]);
    assert!(ids.contains(&format!("{FORMAT}:opt.0")));
}

#[test]
fn an_older_server_or_a_failure_feeds_the_static_default_descriptor_into_the_same_renderer() {
    let default_input = card(&account_state(), Section::Input).card_ids();
    let not_served = state_with(ready(DescribedSettings::NotServed));
    assert_eq!(card(&not_served, Section::Input).card_ids(), default_input);
    assert_eq!(
        card(&not_served, Section::Region).card_ids(),
        vec![TZ.to_owned(), LANGUAGE.into(), FORMAT.into()]
    );
    for id in [
        format!("{MATCH}:opt.0"),
        format!("{SENSITIVITY}:down"),
        format!("{SENSITIVITY}:up"),
        RAW.to_owned(),
        FLIP_SCROLL.to_owned(),
        NINTENDO.to_owned(),
    ] {
        assert!(
            default_input.contains(&id),
            "older server must render {id} via the descriptor path"
        );
    }
    let failed = state_with(AccountResource {
        status: AccountStatus::Failed,
        value: Some(described("region_input")),
        failure: None,
    });
    assert_eq!(card(&failed, Section::Input).card_ids(), default_input);

    // Activating and saving on an older server (NotServed) goes through the same descriptor path.
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, not_served);
    assert!(rig.model.navigate(Route::Account));
    rig.model.activate(&Section::Input.id()).unwrap();
    rig.model.activate(RAW).unwrap();
    runtime.run_jobs();
    assert!(
        runtime
            .player
            .borrow()
            .dispatched
            .iter()
            .any(|a| a.contains("UpdateRegionInput") && a.contains("raw_mouse: Some(Set(true))")),
        "older server edit saves through the unified described_press handler"
    );
    assert!(
        rig.model.activate("account.input.raw-mouse").is_err(),
        "legacy duplicate element id is removed"
    );
}

#[test]
fn a_saved_zone_outside_the_options_is_shown_and_picked_back() {
    let store = Store::new();
    let mut state = state_with(ready(described("region_input")));
    let mut region = region_value();
    region.region.timezone = Some("Pacific/Chatham".into());
    state.account.region_input = ready(region);
    let (mut rig, runtime) = playing_home_rig(&store, state);
    assert!(rig.model.navigate(Route::Account));
    rig.model.activate(&Section::Region.id()).unwrap();
    rig.model.activate(TZ).unwrap();
    let dialog = account_of(&rig).dialog.expect("the described list");
    assert_eq!(dialog.title, "Time zone");
    let rows: Vec<_> = dialog.list.iter().map(|o| o.label.as_str()).collect();
    assert_eq!(
        rows.len(),
        4,
        "install default, two options, the saved zone: {rows:?}"
    );
    assert!(rows[0].starts_with("Install default"));
    let current = dialog.list.iter().position(|o| o.selected).unwrap();
    assert_eq!(current, 3);
    assert!(rows[3].contains("Chatham"));
    rig.model.activate(&account::pick_id(1)).unwrap();
    runtime.run_jobs();
    assert!(runtime.player.borrow().dispatched.iter().any(|a| {
        a.contains("UpdateRegionInput") && a.contains(r#"timezone: Some(Set("Africa/Abidjan"))"#)
    }));
}

#[test]
fn a_described_press_saves_through_the_typed_update() {
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, state_with(ready(described("region_input"))));
    assert!(rig.model.navigate(Route::Account));
    rig.model.activate(&Section::Input.id()).unwrap();
    rig.model.activate(RAW).unwrap();
    runtime.run_jobs();
    let sent = |needle: &str| {
        runtime
            .player
            .borrow()
            .dispatched
            .iter()
            .any(|a| a.contains("UpdateRegionInput") && a.contains(needle))
    };
    assert!(
        sent("raw_mouse: Some(Set(true))"),
        "{:?}",
        runtime.player.borrow().dispatched
    );
    assert!(
        !sent("match_cursor: Some"),
        "only the changed value is sent"
    );
}

/// #41: the Region card's own group says its description once, as the card's sub-line, not again
/// as the first block. A group sharing a card keeps its heading and description above its rows.
#[test]
fn the_region_cards_own_group_says_its_description_once() {
    let state = state_with(ready(described("region_input")));
    let region = card(&state, Section::Region);
    let description = "Used by your games from your next launch.";
    assert_eq!(region.card.sub, description);
    let notes: Vec<&String> = region
        .card
        .blocks
        .iter()
        .filter_map(|block| match block {
            Block::Note { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert!(
        !notes.iter().any(|text| text.as_str() == description),
        "{notes:?}"
    );
    let not_served = state_with(AccountResource::default());
    assert_eq!(
        card(&not_served, Section::Region).card.sub,
        Section::Region.sub_line(Form::Desktop),
        "no descriptor: the built-in line"
    );
}

/// #41, the Input card: its own described group is the card's, so the card says its title and
/// description once. The group's rows go under the Mouse heading, not under a second "Input".
#[test]
fn the_input_cards_own_group_says_its_title_and_description_once() {
    let mut descriptor = SettingsDescriptor::parse(&fixture("region_input")).unwrap();
    let description = "Mouse and keyboard behaviour in your games.";
    for group in &mut descriptor.groups {
        if group.id == "input" {
            group.description = Some(description.into());
        }
    }
    let state = state_with(ready(DescribedSettings::Described(descriptor)));
    let input = card(&state, Section::Input);
    assert_eq!(input.card.sub, description);
    let texts: Vec<&str> = input
        .card
        .blocks
        .iter()
        .filter_map(|block| match block {
            Block::Note { text, .. } | Block::Kicker { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(!texts.contains(&description), "{texts:?}");
    assert!(!texts.contains(&"Input"), "no second title: {texts:?}");
    // Its rows come first, under the card's own title, ahead of the built-in Keyboard part.
    let ids = input.card_ids();
    let first_described = ids
        .iter()
        .position(|id| id.starts_with("account.described."));
    assert!(first_described.is_some(), "{ids:?}");
    if let Some(keyboard) = ids.iter().position(|id| id == account::INPUT_LAYOUT) {
        assert!(first_described < Some(keyboard), "{ids:?}");
    }

    let not_served = state_with(AccountResource::default());
    assert_eq!(
        card(&not_served, Section::Input).card.sub,
        Section::Input.sub_line(Form::Desktop),
        "no descriptor: the built-in line"
    );
}

fn described_json(doc: serde_json::Value) -> DescribedSettings {
    DescribedSettings::Described(SettingsDescriptor::parse(&doc).unwrap())
}

const LANGUAGE_SAVE: &str = "account.described.region_input.region.language:save";

#[test]
fn server_options_are_used_verbatim_and_in_order_without_adding_client_options() {
    let doc = serde_json::json!({
        "revision": "opts-order",
        "groups": [
            {
                "id": "region",
                "title": "Region",
                "fields": [
                    {
                        "id": "region.timezone",
                        "resource": "region_input",
                        "kind": "timezone",
                        "label": "Time zone",
                        "options": [
                            { "value": "Asia/Tokyo", "label": "Tokyo Server Label" },
                            { "value": "Europe/London", "label": "London Server Label" }
                        ]
                    },
                    {
                        "id": "region.language",
                        "resource": "region_input",
                        "kind": "choice",
                        "label": "Language",
                        "options": [
                            { "value": "ja-JP", "label": "Japanese (Server)" },
                            { "value": "fr-FR", "label": "French (Server)" },
                            { "value": "en-GB", "label": "British (Server)" }
                        ]
                    },
                    {
                        "id": "region.region_format",
                        "resource": "region_input",
                        "kind": "choice",
                        "label": "Format",
                        "options": [
                            { "value": "ja-JP", "label": "Japan Format" },
                            { "value": "de-DE", "label": "Germany Format" },
                            { "value": "fr-FR", "label": "France Format" },
                            { "value": "en-AU", "label": "Australia Format" },
                            { "value": "en-GB", "label": "UK Format" }
                        ]
                    }
                ]
            },
            {
                "id": "input",
                "title": "Input",
                "fields": [
                    {
                        "id": "input.match_cursor",
                        "resource": "region_input",
                        "kind": "choice",
                        "label": "Cursor matching",
                        "options": [
                            { "value": "off", "label": "Never match" },
                            { "value": "on", "label": "Always match" }
                        ]
                    }
                ]
            }
        ]
    });
    let state = state_with(ready(described_json(doc)));

    // Segmented choice (<= 4 server options): exact server order and labels, no client additions.
    let region_page = card(&state, Section::Region);
    let lang_opts: Vec<&str> = region_page
        .card
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Choice { label, options, .. } if label == "Language" => {
                Some(options.iter().map(|o| o.label.as_str()).collect())
            }
            _ => None,
        })
        .expect("server language options as segmented choice");
    assert_eq!(
        lang_opts,
        vec!["Japanese (Server)", "French (Server)", "British (Server)"]
    );

    // Picker (> 4 server options): exact server order and labels, no client additions.
    let store = Store::new();
    let (mut rig, _runtime) = playing_home_rig(&store, state.clone());
    assert!(rig.model.navigate(Route::Account));
    rig.model.activate(&Section::Region.id()).unwrap();
    rig.model.activate(FORMAT).unwrap();
    let dialog = account_of(&rig).dialog.expect("format picker");
    let format_labels: Vec<&str> = dialog.list.iter().map(|o| o.label.as_str()).collect();
    assert_eq!(
        format_labels,
        vec![
            "Same as language",
            "Japan Format",
            "Germany Format",
            "France Format",
            "Australia Format",
            "UK Format",
        ]
    );
    rig.model.activate(account::PICK_CANCEL).unwrap();

    // Timezone picker uses server options verbatim in server order (no TIMEZONES added).
    rig.model.activate(TZ).unwrap();
    let tz_dialog = account_of(&rig).dialog.expect("timezone picker");
    let tz_labels: Vec<&str> = tz_dialog.list.iter().map(|o| o.label.as_str()).collect();
    assert_eq!(
        tz_labels,
        vec![
            "Install default (UTC)",
            "Tokyo Server Label",
            "London Server Label",
        ]
    );

    // Match cursor uses server options verbatim when no outside value is saved ("auto" not added).
    let mut unset_cursor = state.clone();
    let mut region = region_value();
    region.input.match_cursor = None;
    unset_cursor.account.region_input = ready(region);
    let input_page = card(&unset_cursor, Section::Input);
    let cursor_opts: Vec<&str> = input_page
        .card
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Choice { label, options, .. } if label == "Cursor matching" => {
                Some(options.iter().map(|o| o.label.as_str()).collect())
            }
            _ => None,
        })
        .expect("server match_cursor options");
    assert_eq!(cursor_opts, vec!["Never match", "Always match"]);

    // With "auto" saved outside the server options, Rule 6 preserves it at the end.
    let saved_outside = card(&state, Section::Input);
    let with_saved: Vec<&str> = saved_outside
        .card
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Choice { label, options, .. } if label == "Cursor matching" => {
                Some(options.iter().map(|o| o.label.as_str()).collect())
            }
            _ => None,
        })
        .expect("server match_cursor options with saved outside value");
    assert_eq!(with_saved, vec!["Never match", "Always match", "auto"]);
}

#[test]
fn client_lists_are_fallback_when_server_sends_no_options_and_keyboard_stays_client_owned() {
    let doc = serde_json::json!({
        "revision": "no-opts",
        "groups": [
            {
                "id": "region",
                "title": "Region",
                "fields": [
                    { "id": "region.timezone", "resource": "region_input", "kind": "timezone", "label": "Timezone" },
                    { "id": "region.language", "resource": "region_input", "kind": "choice", "label": "Language",
                      "constraints": { "pattern": "^[a-z]{2,3}-[A-Z]{2}$" } },
                    { "id": "region.region_format", "resource": "region_input", "kind": "choice", "label": "Region format",
                      "constraints": { "pattern": "^[a-z]{2,3}-[A-Z]{2}$" } }
                ]
            },
            {
                "id": "input",
                "title": "Input",
                "fields": [
                    { "id": "input.match_cursor", "resource": "region_input", "kind": "choice", "label": "Match cursor" },
                    { "id": "input.keyboard", "resource": "region_input", "kind": "choice", "label": "Server keyboard",
                      "options": [ { "value": "us", "label": "Server US" } ] }
                ]
            }
        ]
    });
    let mut state = state_with(ready(described_json(doc)));
    let mut region = region_value();
    region.default_input.keyboard = Some(quasar_client_core::player::KeyboardLayout {
        layout: "us".into(),
        variant: String::new(),
    });
    state.account.region_input = ready(region);

    let store = Store::new();
    let (mut rig, _runtime) = playing_home_rig(&store, state.clone());
    assert!(rig.model.navigate(Route::Account));
    rig.model.activate(&Section::Region.id()).unwrap();

    // Timezone falls back to TIMEZONES.
    rig.model.activate(TZ).unwrap();
    let tz_count = account_of(&rig).dialog.unwrap().list.len();
    assert_eq!(tz_count, 1 + account::TIMEZONES.len());
    rig.model.activate(account::PICK_CANCEL).unwrap();

    // Language falls back to LANGUAGES.
    rig.model.activate(LANGUAGE).unwrap();
    let lang_count = account_of(&rig).dialog.unwrap().list.len();
    assert_eq!(lang_count, 1 + account::LANGUAGES.len());
    rig.model.activate(account::PICK_CANCEL).unwrap();

    // Region format falls back to REGION_FORMATS.
    rig.model.activate(FORMAT).unwrap();
    let fmt_count = account_of(&rig).dialog.unwrap().list.len();
    assert_eq!(fmt_count, 1 + account::REGION_FORMATS.len());
    rig.model.activate(account::PICK_CANCEL).unwrap();

    // Match cursor falls back to the client trio.
    let input_page = card(&state, Section::Input);
    let cursor_opts: Vec<&str> = input_page
        .card
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Choice { label, options, .. } if label == "Match cursor" => {
                Some(options.iter().map(|o| o.label.as_str()).collect())
            }
            _ => None,
        })
        .expect("fallback match_cursor trio");
    assert_eq!(cursor_opts, vec!["Auto", "Always on", "Off"]);

    // `input.keyboard` is excluded by the contract: client keeps its own Layout/Variant pickers.
    let ids = input_page.card_ids();
    assert!(ids.contains(&account::INPUT_LAYOUT.to_owned()));
    assert!(ids.contains(&account::INPUT_VARIANT.to_owned()));
    assert!(!ids.iter().any(|id| id.contains("input.keyboard")));
}

#[test]
fn unknown_server_option_values_are_shown_and_selectable() {
    let doc = serde_json::json!({
        "revision": "unknown-opts",
        "groups": [
            {
                "id": "region",
                "title": "Region",
                "fields": [
                    {
                        "id": "region.timezone",
                        "resource": "region_input",
                        "kind": "timezone",
                        "label": "Time zone",
                        "options": [
                            { "value": "Mars/Olympus", "label": "Olympus Mons" },
                            { "value": "UTC", "label": "UTC" }
                        ]
                    },
                    {
                        "id": "region.language",
                        "resource": "region_input",
                        "kind": "choice",
                        "label": "Language",
                        "options": [
                            { "value": "eo-XX", "label": "Esperanto" },
                            { "value": "en-GB", "label": "English (UK)" }
                        ]
                    }
                ]
            },
            {
                "id": "input",
                "title": "Input",
                "fields": [
                    {
                        "id": "input.match_cursor",
                        "resource": "region_input",
                        "kind": "choice",
                        "label": "Match cursor",
                        "options": [
                            { "value": "adaptive", "label": "Adaptive" },
                            { "value": "off", "label": "Off" }
                        ]
                    }
                ]
            }
        ]
    });
    let mut state = state_with(ready(described_json(doc)));
    let mut region = region_value();
    region.region.timezone = Some("Mars/Olympus".into());
    region.region.language = Some("eo-XX".into());
    region.input.match_cursor = Some(MatchCursor::Unknown("adaptive".into()));
    state.account.region_input = ready(region);

    // Saved unknown server option values render with the server's labels.
    let region_page = card(&state, Section::Region);
    let tz_shown = region_page
        .card
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Picker { id, value, .. } if id == TZ => Some(value.as_str()),
            _ => None,
        })
        .unwrap();
    assert_eq!(tz_shown, "Olympus Mons");

    let lang_opts: Vec<(&str, bool)> = region_page
        .card
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Choice { label, options, .. } if label == "Language" => Some(
                options
                    .iter()
                    .map(|o| (o.label.as_str(), o.selected))
                    .collect(),
            ),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        lang_opts,
        vec![("Esperanto", true), ("English (UK)", false)]
    );

    let input_page = card(&state, Section::Input);
    let cursor_opts: Vec<(&str, bool)> = input_page
        .card
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Choice { label, options, .. } if label == "Match cursor" => Some(
                options
                    .iter()
                    .map(|o| (o.label.as_str(), o.selected))
                    .collect(),
            ),
            _ => None,
        })
        .unwrap();
    assert_eq!(cursor_opts, vec![("Adaptive", true), ("Off", false)]);

    // Picking an unknown server option value dispatches that exact value.
    let mut start_state = state;
    start_state.account.region_input = ready(region_value());
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, start_state);
    assert!(rig.model.navigate(Route::Account));
    rig.model.activate(&Section::Input.id()).unwrap();
    rig.model.activate(&format!("{MATCH}:opt.0")).unwrap();
    runtime.run_jobs();
    assert!(
        runtime
            .player
            .borrow()
            .dispatched
            .iter()
            .any(|a| { a.contains("UpdateRegionInput") && a.contains(r#"Unknown("adaptive")"#) }),
        "{:?}",
        runtime.player.borrow().dispatched
    );
}

fn text_descriptor() -> serde_json::Value {
    serde_json::json!({
        "revision": "text-edit-1",
        "groups": [ {
            "id": "region",
            "title": "Region",
            "fields": [
                {
                    "id": "region.language",
                    "resource": "region_input",
                    "kind": "text",
                    "label": "Language tag",
                    "help": "BCP-47 tag, e.g. en-GB.",
                    "constraints": {
                        "max_length": 6,
                        "pattern": "^[a-z]{2,3}-[A-Z]{2}$"
                    }
                },
                {
                    "id": "region.region_format",
                    "resource": "region_input",
                    "kind": "text",
                    "label": "Locked format",
                    "read_only": true,
                    "constraints": { "max_length": 10 }
                }
            ]
        } ]
    })
}

#[test]
fn text_edit_dispatches_save_and_supports_clearing_and_read_only() {
    let mut state = state_with(ready(described_json(text_descriptor())));
    let mut region = region_value();
    region.region.language = Some("en-GB".into());
    region.region.region_format = Some("en-GB".into());
    state.account.region_input = ready(region);

    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, state);
    assert!(rig.model.navigate(Route::Account));
    rig.model.activate(&Section::Region.id()).unwrap();

    // Editable text field renders as Block::Field (enabled), with a disabled Save button until edited.
    let page = account_of(&rig);
    let field = page
        .card
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Field { field, .. } if field.id == LANGUAGE => Some(field.clone()),
            _ => None,
        })
        .expect("editable text field");
    assert!(field.enabled);
    assert_eq!(field.text, "en-GB");
    assert_eq!(field.submit.as_deref(), Some(LANGUAGE_SAVE));

    // Read-only text field is disabled and has no Save button.
    let locked = page
        .card
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Field { field, .. } if field.id == FORMAT => Some(field.clone()),
            _ => None,
        })
        .expect("read-only text field");
    assert!(!locked.enabled);
    assert_eq!(locked.submit, None);
    assert!(!page.card_ids().contains(&format!("{FORMAT}:save")));

    // Typing into read-only field is ignored.
    rig.model.account_field_changed(FORMAT, "de-DE");
    assert!(rig.model.activate(&format!("{FORMAT}:save")).is_err());

    // Touch / iOS keyboard traits recognise the described text field.
    assert_eq!(
        crate::elements::keyboard_for(&rig.model.screen(), LANGUAGE),
        Some(crate::elements::Keyboard::Text)
    );

    // Edit text and save: dispatches UpdateRegionInput with the new value.
    rig.model.account_field_changed(LANGUAGE, "fr-FR");
    rig.model.activate(LANGUAGE_SAVE).unwrap();
    runtime.run_jobs();
    rig.model.drain();
    assert!(
        runtime.player.borrow().dispatched.iter().any(|a| {
            a.contains("UpdateRegionInput") && a.contains(r#"language: Some(Set("fr-FR"))"#)
        }),
        "{:?}",
        runtime.player.borrow().dispatched
    );

    // Clearing the text field to empty dispatches Clear (null).
    runtime.player.borrow_mut().dispatched.clear();
    rig.model.account_field_changed(LANGUAGE, "");
    rig.model.activate(LANGUAGE_SAVE).unwrap();
    runtime.run_jobs();
    rig.model.drain();
    assert!(
        runtime
            .player
            .borrow()
            .dispatched
            .iter()
            .any(|a| { a.contains("UpdateRegionInput") && a.contains("language: Some(Clear)") }),
        "{:?}",
        runtime.player.borrow().dispatched
    );
}

#[test]
fn text_field_works_with_tv_on_screen_keyboard() {
    use crate::model::keyboard::Input as KeyInput;

    let mut state = state_with(ready(described_json(text_descriptor())));
    let mut region = region_value();
    region.region.language = Some("de-DE".into());
    state.account.region_input = ready(region);

    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, state);
    assert!(rig.model.navigate(Route::Account));
    rig.model.activate(&Section::Region.id()).unwrap();

    // Controller A / TV Select opens the on-screen keyboard pre-filled with the saved value.
    rig.model.pad_activate(LANGUAGE).unwrap();
    let view = rig
        .model
        .keyboard_view()
        .expect("keyboard opened on text field");
    assert_eq!(view.field, LANGUAGE);
    assert_eq!(view.shown, "de-DE");
    assert!(!view.secure);

    // Erase "DE" and replace with "AT" (so "de-AT"), then Done saves.
    rig.model.keyboard_input(KeyInput::Back);
    rig.model.keyboard_input(KeyInput::Back);
    rig.model.keyboard_input(KeyInput::Char('A'));
    rig.model.keyboard_input(KeyInput::Char('T'));
    assert_eq!(rig.model.keyboard_view().unwrap().shown, "de-AT");
    rig.model.keyboard_input(KeyInput::Done);
    assert!(!rig.model.keyboard_open());

    runtime.run_jobs();
    rig.model.drain();
    assert!(
        runtime.player.borrow().dispatched.iter().any(|a| {
            a.contains("UpdateRegionInput") && a.contains(r#"language: Some(Set("de-AT"))"#)
        }),
        "{:?}",
        runtime.player.borrow().dispatched
    );

    // Invalid value submitted via keyboard Done shows constraint error and does not dispatch.
    runtime.player.borrow_mut().dispatched.clear();
    rig.model.pad_activate(LANGUAGE).unwrap();
    rig.model.keyboard_input(KeyInput::Char('!'));
    rig.model.keyboard_input(KeyInput::Done);
    runtime.run_jobs();
    assert!(
        !runtime
            .player
            .borrow()
            .dispatched
            .iter()
            .any(|a| a.contains("UpdateRegionInput")),
        "invalid keyboard Done must not dispatch"
    );
    assert!(account_of(&rig).card.blocks.iter().any(|b| matches!(
        b,
        Block::Note {
            tone: Tone::Error,
            live: true,
            ..
        }
    )));
}

#[test]
fn text_constraint_validation_blocks_invalid_saves_and_shows_error() {
    let state = state_with(ready(described_json(text_descriptor())));
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, state);
    assert!(rig.model.navigate(Route::Account));
    rig.model.activate(&Section::Region.id()).unwrap();

    let errors = |rig: &Rig| -> Vec<String> {
        account_of(rig)
            .card
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Note {
                    text,
                    tone: Tone::Error,
                    live: true,
                } => Some(text.clone()),
                _ => None,
            })
            .collect()
    };

    // Exceeding max_length (6 code points): refused locally, nothing dispatched.
    rig.model.account_field_changed(LANGUAGE, "en-GBxx");
    rig.model.activate(LANGUAGE_SAVE).unwrap();
    runtime.run_jobs();
    assert!(
        !runtime
            .player
            .borrow()
            .dispatched
            .iter()
            .any(|a| a.contains("UpdateRegionInput")),
        "invalid length must not dispatch"
    );
    assert_eq!(errors(&rig), vec!["Use at most 6 characters."]);

    // Pattern mismatch: refused locally, nothing dispatched.
    rig.model.account_field_changed(LANGUAGE, "bad");
    assert!(errors(&rig).is_empty(), "editing clears prior error");
    rig.model.activate(LANGUAGE_SAVE).unwrap();
    runtime.run_jobs();
    assert!(
        !runtime
            .player
            .borrow()
            .dispatched
            .iter()
            .any(|a| a.contains("UpdateRegionInput")),
        "pattern mismatch must not dispatch"
    );
    assert_eq!(
        errors(&rig),
        vec!["Value does not match the required format."]
    );

    // Fixing to a valid value clears the error and dispatches.
    rig.model.account_field_changed(LANGUAGE, "en-GB");
    rig.model.activate(LANGUAGE_SAVE).unwrap();
    runtime.run_jobs();
    assert!(runtime
        .player
        .borrow()
        .dispatched
        .iter()
        .any(|a| a.contains("UpdateRegionInput") && a.contains(r#"language: Some(Set("en-GB"))"#)));
}

#[test]
fn a_refused_text_save_keeps_the_value_and_shows_the_servers_message() {
    let state = state_with(ready(described_json(text_descriptor())));
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, state);
    assert!(rig.model.navigate(Route::Account));
    rig.model.activate(&Section::Region.id()).unwrap();

    rig.model.account_field_changed(LANGUAGE, "zz-ZZ");
    rig.model.activate(LANGUAGE_SAVE).unwrap();

    let server_msg = "locale zz-ZZ is not installed on this server";
    {
        let mut player = runtime.player.borrow_mut();
        player.account.region_input.status = AccountStatus::Failed;
        player.account.region_input.failure = Some(PlayerProblem {
            retryable: false,
            ..problem(ProblemKind::Control, server_msg)
        });
    }
    runtime.run_jobs();
    rig.model.drain();

    // Attempted text stays in the field; section shows refusal with Details revealing the server's message.
    let shown = account_of(&rig)
        .card
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Field { field, .. } if field.id == LANGUAGE => Some(field.text.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(shown, "zz-ZZ");
    let (line, tone) = notice_of(&account_of(&rig)).expect("refusal status line");
    assert_eq!(tone, Tone::Error);
    assert!(
        line.contains("Could not save your region settings."),
        "{line}"
    );

    rig.model
        .activate(&account::save_details_id(Section::Region))
        .unwrap();
    let notes: Vec<String> = account_of(&rig)
        .card
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Note { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(
        notes.iter().any(|n| n.contains(server_msg)),
        "expected server message under Details: {notes:?}"
    );
}

fn text_field_state(page: &account::Account, field_id: &str, save_id: &str) -> (String, bool) {
    let text = page
        .card
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Field { field, .. } if field.id == field_id => Some(field.text.clone()),
            _ => None,
        })
        .expect("described text field");
    let save_enabled = page
        .card
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Buttons { buttons } => buttons
                .iter()
                .find(|btn| btn.id == save_id)
                .map(|btn| btn.enabled),
            _ => None,
        })
        .expect("described text Save button");
    (text, save_enabled)
}

#[test]
fn tv_keyboard_cancel_and_back_restore_opened_value_and_disable_save() {
    use crate::model::keyboard::Input as KeyInput;

    let mut state = state_with(ready(described_json(text_descriptor())));
    let mut region = region_value();
    region.region.language = Some("de-DE".into());
    state.account.region_input = ready(region);

    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, state);
    assert!(rig.model.navigate(Route::Account));
    rig.model.activate(&Section::Region.id()).unwrap();
    assert_eq!(
        text_field_state(&account_of(&rig), LANGUAGE, LANGUAGE_SAVE),
        ("de-DE".into(), false)
    );

    // Cancel (Close) after typing restores the opened value and disables Save.
    rig.model.pad_activate(LANGUAGE).unwrap();
    rig.model.keyboard_input(KeyInput::Char('x'));
    assert_eq!(
        text_field_state(&account_of(&rig), LANGUAGE, LANGUAGE_SAVE),
        ("de-DEx".into(), true)
    );
    rig.model.keyboard_input(KeyInput::Close);
    assert!(!rig.model.keyboard_open());
    assert_eq!(
        text_field_state(&account_of(&rig), LANGUAGE, LANGUAGE_SAVE),
        ("de-DE".into(), false),
        "Cancel must restore the opened value and disable Save"
    );

    // Back past empty closes the keyboard, restores the opened value, and disables Save.
    rig.model.pad_activate(LANGUAGE).unwrap();
    for _ in 0..5 {
        rig.model.keyboard_input(KeyInput::Back);
    }
    assert!(rig.model.keyboard_open());
    assert_eq!(
        text_field_state(&account_of(&rig), LANGUAGE, LANGUAGE_SAVE),
        (String::new(), true)
    );
    rig.model.keyboard_input(KeyInput::Back);
    assert!(!rig.model.keyboard_open());
    assert_eq!(
        text_field_state(&account_of(&rig), LANGUAGE, LANGUAGE_SAVE),
        ("de-DE".into(), false),
        "Back-to-close must restore the opened value and disable Save"
    );

    // When a draft already existed before opening the keyboard, Cancel restores that draft.
    rig.model.account_field_changed(LANGUAGE, "fr-FR");
    assert_eq!(
        text_field_state(&account_of(&rig), LANGUAGE, LANGUAGE_SAVE),
        ("fr-FR".into(), true)
    );
    rig.model.pad_activate(LANGUAGE).unwrap();
    rig.model.keyboard_input(KeyInput::Char('z'));
    rig.model.keyboard_input(KeyInput::Close);
    assert_eq!(
        text_field_state(&account_of(&rig), LANGUAGE, LANGUAGE_SAVE),
        ("fr-FR".into(), true),
        "Cancel must restore whatever value the field had when the keyboard opened"
    );

    runtime.run_jobs();
    assert!(
        !runtime
            .player
            .borrow()
            .dispatched
            .iter()
            .any(|a| a.contains("UpdateRegionInput")),
        "Cancel/Back must never dispatch a save"
    );

    // Unset field: Cancel restores empty and leaves Save disabled.
    let empty_state = state_with(ready(described_json(text_descriptor())));
    let (mut empty_rig, _) = playing_home_rig(&store, empty_state);
    assert!(empty_rig.model.navigate(Route::Account));
    empty_rig.model.activate(&Section::Region.id()).unwrap();
    assert_eq!(
        text_field_state(&account_of(&empty_rig), LANGUAGE, LANGUAGE_SAVE),
        (String::new(), false)
    );
    empty_rig.model.pad_activate(LANGUAGE).unwrap();
    empty_rig.model.keyboard_input(KeyInput::Char('a'));
    assert_eq!(
        text_field_state(&account_of(&empty_rig), LANGUAGE, LANGUAGE_SAVE),
        ("a".into(), true)
    );
    empty_rig.model.keyboard_input(KeyInput::Close);
    assert_eq!(
        text_field_state(&account_of(&empty_rig), LANGUAGE, LANGUAGE_SAVE),
        (String::new(), false)
    );
}

#[test]
fn tv_keyboard_done_while_save_in_flight_shows_refusal_on_status_line() {
    use crate::model::keyboard::Input as KeyInput;

    let state = state_with(ready(described_json(text_descriptor())));
    let store = Store::new();
    let (mut rig, runtime) = playing_home_rig(&store, state);
    assert!(rig.model.navigate(Route::Account));

    // Start an Input save and leave it in flight (do not run worker jobs yet).
    rig.model.activate(&Section::Input.id()).unwrap();
    rig.model.activate(RAW).unwrap();

    // Switch to Region, type into the described text field via TV keyboard, and press Done.
    rig.model.activate(&Section::Region.id()).unwrap();
    rig.model.pad_activate(LANGUAGE).unwrap();
    for ch in "fr-FR".chars() {
        rig.model.keyboard_input(KeyInput::Char(ch));
    }
    rig.model.keyboard_input(KeyInput::Done);
    assert!(!rig.model.keyboard_open());

    let page = account_of(&rig);
    let (line, tone) = notice_of(&page).expect("refusal must appear on Region status line");
    assert_eq!(tone, Tone::Error);
    assert!(
        line.to_lowercase().contains("in flight"),
        "expected in-flight refusal on status line, got {line:?}"
    );
    // The typed draft is kept so the user can retry once the in-flight save finishes.
    assert_eq!(
        text_field_state(&page, LANGUAGE, LANGUAGE_SAVE),
        ("fr-FR".into(), true)
    );

    // Only the Input save runs; the refused text save was never queued.
    runtime.run_jobs();
    rig.model.drain();
    assert!(
        !runtime
            .player
            .borrow()
            .dispatched
            .iter()
            .any(|a| a.contains("language: Some")),
        "refused in-flight Done must not dispatch language update"
    );
}

#[test]
fn described_sections_with_editable_text_show_accurate_idle_copy_and_empty_fixture() {
    let notes_of = |page: &account::Account| -> Vec<String> {
        page.card
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Note { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    };

    // Default Region and Input (no text fields) keep "Saved as you pick.".
    let default_region = notes_of(&card(&account_state(), Section::Region));
    assert!(
        default_region.iter().any(|n| n == "Saved as you pick."),
        "{default_region:?}"
    );
    let default_input = notes_of(&card(&account_state(), Section::Input));
    assert!(
        default_input.iter().any(|n| n == "Saved as you pick."),
        "{default_input:?}"
    );

    // Region with an editable text field + choices explains Save is used for text fields.
    let text_state = state_with(ready(described_json(text_descriptor())));
    let region_notes = notes_of(&card(&text_state, Section::Region));
    assert!(
        !region_notes.iter().any(|n| n == "Saved as you pick."),
        "must not say Saved as you pick over an editable text field: {region_notes:?}"
    );
    assert!(
        region_notes
            .iter()
            .any(|n| n == "Choices save as you pick; use Save for text fields."),
        "{region_notes:?}"
    );

    // A read-only text field has no Save button, so the section keeps "Saved as you pick.".
    let ro_doc = serde_json::json!({
        "revision": "ro-only",
        "groups": [ {
            "id": "region",
            "title": "Region",
            "fields": [
                {
                    "id": "region.language",
                    "resource": "region_input",
                    "kind": "text",
                    "label": "Locked language",
                    "read_only": true
                }
            ]
        } ]
    });
    let ro_notes = notes_of(&card(
        &state_with(ready(described_json(ro_doc))),
        Section::Region,
    ));
    assert!(
        ro_notes.iter().any(|n| n == "Saved as you pick."),
        "{ro_notes:?}"
    );

    // Region where every field is an editable text field says "Use Save for text fields.".
    let all_text_doc = serde_json::json!({
        "revision": "all-text",
        "groups": [ {
            "id": "region",
            "title": "Region",
            "fields": [
                { "id": "region.timezone", "resource": "region_input", "kind": "text", "label": "Zone" },
                { "id": "region.language", "resource": "region_input", "kind": "text", "label": "Lang" },
                { "id": "region.region_format", "resource": "region_input", "kind": "text", "label": "Format" }
            ]
        } ]
    });
    let all_text_notes = notes_of(&card(
        &state_with(ready(described_json(all_text_doc))),
        Section::Region,
    ));
    assert!(
        all_text_notes
            .iter()
            .any(|n| n == "Use Save for text fields."),
        "{all_text_notes:?}"
    );

    // An unknown group hosted on Input holding an editable text field updates Input's idle line.
    let unknown_text_doc = serde_json::json!({
        "revision": "unknown-text",
        "groups": [ {
            "id": "locale_extra",
            "title": "Locale",
            "fields": [
                { "id": "region.language", "resource": "region_input", "kind": "text", "label": "Tag" }
            ]
        } ]
    });
    let input_notes = notes_of(&card(
        &state_with(ready(described_json(unknown_text_doc))),
        Section::Input,
    ));
    assert!(
        input_notes
            .iter()
            .any(|n| n == "Choices save as you pick; use Save for text fields."),
        "{input_notes:?}"
    );

    // New empty-field fixture shows empty text, visible placeholder, and disabled Save.
    let empty_fixture = crate::fixtures::all()
        .into_iter()
        .find(|f| f.name == "account-described-text-empty")
        .expect("account-described-text-empty fixture");
    let crate::screens::Screen::Frame(frame) = empty_fixture.screen else {
        panic!("expected Frame");
    };
    let crate::screens::Page::Account(page) = frame.page else {
        panic!("expected Account page");
    };
    let field = page
        .card
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Field { field, .. } if field.id == LANGUAGE => Some(field.clone()),
            _ => None,
        })
        .expect("empty fixture text field");
    assert_eq!(field.text, "");
    assert_eq!(field.placeholder, "Install default (English (US))");
    assert_eq!(
        text_field_state(&page, LANGUAGE, LANGUAGE_SAVE),
        (String::new(), false)
    );
}
