//! The game page's rules (`model::game`), with the web client's cases where it has them
//! (`related.test.ts`, `launchPlan.test.ts`, `GamePage.test.tsx`).

use quasar_client_core::player::{
    AccountResource, AccountStatus, AppDetails, AppProfiles, LibraryItem, LibraryItemKind,
    LibraryState, PlayHistoryEntry, ProfileOption, ProfilePreferences,
};
use uuid::Uuid;

use super::*;
use crate::fixtures::{fake_id, fake_items_with_details, fake_profiles, NOW_MS};
use crate::screens::GameStatus;

fn item(n: u128, name: &str, genres: &[&str]) -> LibraryItem {
    let mut item = fake_items_with_details()[0].clone();
    item.id = Uuid::from_u128(n);
    item.name = name.to_owned();
    item.genres = genres.iter().map(|g| (*g).to_owned()).collect();
    item.kind = LibraryItemKind::Game;
    item
}

fn ready<T>(value: T) -> AccountResource<T> {
    AccountResource {
        status: AccountStatus::Ready,
        value: Some(value),
        failure: None,
    }
}

fn status<T>(status: AccountStatus) -> AccountResource<T> {
    AccountResource {
        status,
        value: None,
        failure: None,
    }
}

fn menu(profiles: Vec<ProfileOption>) -> AppProfiles {
    AppProfiles {
        status: AccountStatus::Ready,
        profiles: Some(profiles),
        requested_at_unix_ms: 0,
        network_measured: Some(true),
    }
}

fn prefs(global: Option<&str>, own: Option<&str>, overrides: Option<bool>) -> ProfilePreferences {
    ProfilePreferences {
        default_profile_id: own.map(str::to_owned),
        global_default_profile_id: global.map(str::to_owned),
        user_overrides_allowed: overrides,
        steam_dialogs: None,
    }
}

fn input<'a>(
    library: &'a LibraryState,
    app: Uuid,
    profiles: Option<&'a AppProfiles>,
    preferences: &'a AccountResource<ProfilePreferences>,
    history: &'a AccountResource<Vec<PlayHistoryEntry>>,
    pending: &'a HashMap<Uuid, PendingFavourite>,
) -> GameInput<'a> {
    GameInput {
        app_id: app,
        library,
        profiles,
        preferences,
        history,
        pending,
        can_play: true,
        launching: false,
        form: crate::device::Form::Mac,
        notice: None,
        codecs: quasar_client_core::capability::CodecMap::videotoolbox_floor(),
        pyrowave: crate::device::PyroWaveDecoder::NotYet,
        remembered: None,
        options: None,
        default_shown: None,
        default_notice: None,
        now_ms: NOW_MS,
    }
}

#[test]
fn more_like_this_ranks_by_specific_genres_shared() {
    let me = item(1, "Me", &["Action", "RPG", "Indie"]);
    let items = vec![
        me.clone(),
        item(2, "Only indie", &["Indie"]),
        item(3, "One", &["Action"]),
        item(4, "Two", &["Action", "RPG"]),
        item(5, "Also one", &["RPG", "Casual"]),
    ];
    let names: Vec<&str> = more_like_this(&items, &me)
        .iter()
        .map(|item| item.name.as_str())
        .collect();
    // Indie is broad: sharing only it is no likeness. Ties keep the library's order.
    assert_eq!(names, ["Two", "One", "Also one"]);
}

#[test]
fn more_like_this_skips_non_games_and_needs_genres() {
    let me = item(1, "Me", &["Racing"]);
    let mut desktop = item(2, "Desktop", &["Racing"]);
    desktop.kind = LibraryItemKind::Desktop;
    let items = vec![me.clone(), desktop];
    assert!(more_like_this(&items, &me).is_empty());
    let bare = item(3, "Bare", &[]);
    assert!(more_like_this(&[bare.clone(), item(4, "X", &["Racing"])], &bare).is_empty());
    let many: Vec<LibraryItem> = (0..10)
        .map(|n| item(10 + n, &format!("G{n}"), &["Racing"]))
        .collect();
    assert_eq!(more_like_this(&many, &me).len(), RELATED_SIZE);
}

#[test]
fn the_facts_line_and_credits_name_only_what_is_known() {
    let mut rally = item(1, "Rally", &["Racing", "Sports", "Arcade"]);
    rally.details = AppDetails {
        developer: Some("Gravel Works".into()),
        publisher: Some("Gravel Works".into()),
        release_date: Some("9 Jul, 2013".into()),
        controller_support: Some("full".into()),
        ..AppDetails::default()
    };
    assert_eq!(
        meta_line(&rally).as_deref(),
        Some("Racing, Sports · Gravel Works · 2013")
    );
    assert_eq!(
        credits(&rally.details),
        [
            ("Developer".to_owned(), "Gravel Works".to_owned()),
            ("Released".to_owned(), "9 Jul, 2013".to_owned()),
            ("Controller".to_owned(), "Full support".to_owned()),
        ],
        "the publisher is the developer: said once"
    );
    rally.genres.clear();
    rally.details = AppDetails::default();
    assert_eq!(meta_line(&rally), None);
    assert!(credits(&rally.details).is_empty());
}

#[test]
fn the_settings_line_checks_then_names_the_servers_pick() {
    let details = AppDetails::default();
    let loaded = menu(fake_profiles());
    let preferences = ready(prefs(Some("balanced-1080p60"), None, Some(true)));

    let checking = stream_settings(None, &preferences, &details);
    assert_eq!(
        checking.placeholder.as_deref(),
        Some("Checking this device…")
    );
    assert_eq!(checking.action, SettingsAction::Change { enabled: false });
    let waiting = stream_settings(Some(&loaded), &status(AccountStatus::Loading), &details);
    assert_eq!(
        waiting.placeholder.as_deref(),
        Some("Checking this device…")
    );

    let line = stream_settings(Some(&loaded), &preferences, &details);
    assert_eq!(line.groups, ["Default settings"]);
    assert_eq!(
        line.chosen_by.as_deref(),
        Some("(chosen by the server at launch)")
    );
    assert_eq!(line.action, SettingsAction::Change { enabled: true });
    assert_eq!(line.tone, Tone::Ok);
    assert_eq!(line.note, "The recommendation here is 1080p at 60 fps.");
    assert!(!line.dead_end);
}

#[test]
fn the_settings_line_says_what_failed_with_retry() {
    let details = AppDetails::default();
    let failed = AppProfiles {
        status: AccountStatus::Failed,
        profiles: None,
        requested_at_unix_ms: 0,
        network_measured: Some(true),
    };
    let preferences = ready(prefs(None, None, None));
    let line = stream_settings(Some(&failed), &preferences, &details);
    assert_eq!(line.placeholder.as_deref(), Some("Not available"));
    assert_eq!(line.action, SettingsAction::RetryProfiles);
    assert_eq!(line.tone, Tone::Off);

    let loaded = menu(fake_profiles());
    let line = stream_settings(Some(&loaded), &status(AccountStatus::Failed), &details);
    assert_eq!(line.groups, ["Your stream settings didn't load"]);
    assert_eq!(
        line.chosen_by.as_deref(),
        Some("(Play lets the server choose)")
    );
    assert_eq!(line.action, SettingsAction::RetryPreferences);

    // A refetch that fails keeps the last good menu on show.
    let stale = AppProfiles {
        status: AccountStatus::Failed,
        ..menu(fake_profiles())
    };
    let line = stream_settings(Some(&stale), &preferences, &details);
    assert_eq!(line.groups, ["Default settings"]);
}

/// `launchPlan`: the pin first, then the account's default (not while overrides are off), then
/// the instance's, each only if this app's menu offers it; else the recommendation.
#[test]
fn the_note_follows_the_profile_a_launch_starts() {
    let loaded = menu(fake_profiles());
    let none = AppDetails::default();
    // The account's default is the risky profile: the note says so.
    let risky = ready(prefs(
        Some("balanced-1080p60"),
        Some("smooth-1080p120"),
        Some(true),
    ));
    let line = stream_settings(Some(&loaded), &risky, &none);
    assert_eq!(line.tone, Tone::Risky);
    assert!(!line.dead_end, "a risky profile can still be played");
    // Not one click: Play sends that selection, and the line names it.
    assert_eq!(line.groups, ["1080p", "120 fps", "25 Mbps"]);
    assert_eq!(
        line.chosen_by.as_deref(),
        Some("(codec chosen by the server)")
    );
    assert_eq!(line.note, "This quality may not hold up on this device.");
    // With overrides off the account's default is not honoured, and Change is locked.
    let off = ready(prefs(
        Some("balanced-1080p60"),
        Some("smooth-1080p120"),
        Some(false),
    ));
    let line = stream_settings(Some(&loaded), &off, &none);
    assert_eq!(line.note, "An admin has disabled user profile overrides.");
    assert_eq!(line.action, SettingsAction::Change { enabled: false });
    // A default the menu does not offer is skipped.
    let elsewhere = ready(prefs(Some("not-on-the-menu"), None, Some(true)));
    let line = stream_settings(Some(&loaded), &elsewhere, &none);
    assert_eq!(line.tone, Tone::Ok);
    // The app's pin is never skipped, but an ineligible one does not seed the selection: Play
    // sends the recommendation instead (not one click), as the web client's `launchPlan` does.
    let pinned = AppDetails {
        profile_pin: Some("sharp-4k60".into()),
        ..AppDetails::default()
    };
    let line = stream_settings(Some(&loaded), &elsewhere, &pinned);
    assert_eq!(line.tone, Tone::Ok);
    assert_eq!(line.groups, ["1080p", "60 fps", "15 Mbps"]);
    assert_eq!(line.note, "Recommended for this device.");
    // A forced pin this menu can offer leaves Change open (the panel freezes the rate and the
    // resolution, a codec-only override is accepted); one it cannot offer locks Change.
    let forced = AppDetails {
        profile_pin: Some("balanced-1080p60".into()),
        profile_forced: true,
        ..AppDetails::default()
    };
    let line = stream_settings(Some(&loaded), &elsewhere, &forced);
    assert_eq!(line.action, SettingsAction::Change { enabled: true });
    let unreachable = AppDetails {
        profile_pin: Some("not-on-the-menu".into()),
        profile_forced: true,
        ..AppDetails::default()
    };
    let line = stream_settings(Some(&loaded), &elsewhere, &unreachable);
    assert_eq!(line.note, "This game's settings are fixed by an admin.");
    assert_eq!(line.action, SettingsAction::Change { enabled: false });
}

#[test]
fn nothing_that_can_stream_turns_play_off() {
    let mut profiles = fake_profiles();
    profiles.retain(|profile| profile.id == "sharp-4k60");
    let only_4k = menu(profiles);
    let preferences = ready(prefs(None, None, Some(true)));
    let line = stream_settings(Some(&only_4k), &preferences, &AppDetails::default());
    assert!(line.dead_end);
    assert_eq!(line.note, "Nothing in this list can stream to this device.");

    let items = fake_items_with_details();
    let library = LibraryState::Ready {
        items,
        loaded_at_unix_ms: NOW_MS,
    };
    let history = ready(Vec::new());
    let pending = HashMap::new();
    let page = game_page(&input(
        &library,
        fake_id(1),
        Some(&only_4k),
        &preferences,
        &history,
        &pending,
    ));
    assert!(!page.play_enabled);
    assert!(page.can_launch);
}

#[test]
fn a_loaded_page_has_every_section() {
    let library = LibraryState::Ready {
        items: fake_items_with_details(),
        loaded_at_unix_ms: NOW_MS,
    };
    let loaded = menu(fake_profiles());
    let preferences = ready(prefs(Some("balanced-1080p60"), None, Some(true)));
    let history = ready(crate::fixtures::fake_history());
    let pending = HashMap::new();
    let page = game_page(&input(
        &library,
        fake_id(1),
        Some(&loaded),
        &preferences,
        &history,
        &pending,
    ));
    assert_eq!(page.status, GameStatus::Ready);
    assert_eq!(page.name, "Rally Forever");
    assert!(page.art.is_some() && page.logo.is_some());
    assert_eq!(
        page.meta.as_deref(),
        Some("Racing, Sports · Gravel Works · 2023")
    );
    assert_eq!(
        page.history_line.as_deref(),
        Some("Last played today · 11 h")
    );
    let stats = page.history.as_ref().expect("Your history");
    assert_eq!((stats.total.as_str(), stats.sessions), ("11 h", 14));
    let about = page.about.as_ref().expect("About");
    assert!(about.description.is_some());
    assert_eq!(about.genres, ["Racing", "Sports"]);
    let related = page.related.as_ref().expect("More like this");
    let names: Vec<&str> = related.tiles.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["Frostline"], "the only other racing game");
    assert!(page.play_enabled);
    assert_eq!(page.play_label, "Play");

    let launching = game_page(&GameInput {
        launching: true,
        ..input(
            &library,
            fake_id(1),
            Some(&loaded),
            &preferences,
            &history,
            &pending,
        )
    });
    assert_eq!(launching.play_label, "Starting…");
    assert!(!launching.play_enabled);
}

#[test]
fn a_page_without_its_app_says_why() {
    let preferences = status(AccountStatus::Unloaded);
    let history = status(AccountStatus::Unloaded);
    let pending = HashMap::new();
    for (library, expected) in [
        (LibraryState::Loading, GameStatus::Loading),
        (LibraryState::Failed, GameStatus::Failed),
        (
            LibraryState::Ready {
                items: fake_items_with_details(),
                loaded_at_unix_ms: NOW_MS,
            },
            GameStatus::Missing,
        ),
    ] {
        let page = game_page(&input(
            &library,
            Uuid::from_u128(999),
            None,
            &preferences,
            &history,
            &pending,
        ));
        assert_eq!(page.status, expected);
        assert!(!page.play_enabled);
    }
}

#[test]
fn the_heart_shows_an_optimistic_toggle() {
    let library = LibraryState::Ready {
        items: fake_items_with_details(),
        loaded_at_unix_ms: NOW_MS,
    };
    let preferences = status(AccountStatus::Unloaded);
    let history = status(AccountStatus::Unloaded);
    let mut pending = HashMap::new();
    let app = fake_id(2);
    pending.insert(
        app,
        PendingFavourite {
            shown: true,
            seq: 1,
            answered_at: None,
        },
    );
    let page = game_page(&input(
        &library,
        app,
        None,
        &preferences,
        &history,
        &pending,
    ));
    assert!(page.favourite);
}
