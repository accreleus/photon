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
