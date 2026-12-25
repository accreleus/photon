//! Home's rules (`model::home`), with the web client's own cases where it has them
//! (`homeData.test.ts`, `Shelves`), over the fake server's library (`crate::fixtures`).

use quasar_client_core::player::PlayerProblem;

use super::*;
use crate::fixtures::{fake_highlights, fake_history, fake_id, fake_items, NOW_MS};

const HOUR: i64 = 3_600_000;

fn library() -> LibraryState {
    LibraryState::Ready {
        items: fake_items(),
        loaded_at_unix_ms: NOW_MS,
    }
}

fn ready<T>(value: T) -> AccountResource<T> {
    AccountResource {
        status: AccountStatus::Ready,
        value: Some(value),
        failure: None,
    }
}

fn page(
    library: &LibraryState,
    highlights: Highlights<'_>,
    history: &AccountResource<Vec<PlayHistoryEntry>>,
    pending: &HashMap<Uuid, PendingFavourite>,
) -> Home {
    page_with_layout(
        library,
        highlights,
        history,
        &HomeLayoutState::Unavailable,
        pending,
        None,
    )
}

fn page_with_layout(
    library: &LibraryState,
    highlights: Highlights<'_>,
    history: &AccountResource<Vec<PlayHistoryEntry>>,
    layout: &HomeLayoutState,
    pending: &HashMap<Uuid, PendingFavourite>,
    live: Option<LiveSession>,
) -> Home {
    home_page(&HomeInput {
        library,
        highlights,
        history,
        layout,
        pending,
        can_play: true,
        form: crate::device::Form::Mac,
        notice: None,
        now_ms: NOW_MS,
        live,
    })
}

fn section(id: &str, kind: HomeSectionKind, title: &str, enabled: bool) -> HomeSection {
    HomeSection {
        id: id.into(),
        kind,
        title: title.into(),
        enabled,
    }
}

fn highlight(n: u128, reason: HighlightReason) -> HighlightItem {
    HighlightItem {
        app_id: fake_id(n),
        reason,
        session_id: None,
        session_started_at_unix_ms: None,
        play_seconds: 0,
        last_played_at_unix_ms: None,
    }
}

fn by_id(items: &[LibraryItem]) -> HashMap<Uuid, &LibraryItem> {
    items.iter().map(|item| (item.id, item)).collect()
}

fn rail(home: &Home, kind: RailKind) -> Option<&Rail> {
    home.rails.iter().find(|rail| rail.kind == kind)
}

fn home_frame(home: Home) -> crate::screens::Screen {
    use crate::screens::{Frame, Page, Screen};
    Screen::Frame(Frame {
        route: Route::Home,
        can_go_back: false,
        can_go_forward: false,
        account: "player@example.test".to_owned(),
        server: "quasar.example".to_owned(),
        problem: None,
        not_remembered: None,
        page: Page::Home(home),
        palette: None,
        toast: None,
        account_menu: false,
        couch_leave: false,
        summary: None,
    })
}

fn names(rail: &Rail) -> Vec<&str> {
    rail.tiles.iter().map(|tile| tile.name.as_str()).collect()
}

#[test]
fn play_seconds_elapsed_and_relative_times_read_as_the_web_client_writes_them() {
    assert_eq!(format_play_seconds(2_700), "45 min");
    assert_eq!(format_play_seconds(3_600), "1 h");
    assert_eq!(format_play_seconds(41_220), "11.5 h");
    assert_eq!(format_play_seconds(39_600), "11 h");
    assert_eq!(format_elapsed_minutes(0, 60_000), "1 minute");
    assert_eq!(format_elapsed_minutes(0, 24 * 60_000), "24 minutes");
    assert_eq!(format_elapsed_minutes(0, 125 * 60_000), "2h 5m");
    assert_eq!(
        format_elapsed_minutes(60_000, 0),
        "0 minutes",
        "never negative"
    );
    assert_eq!(format_relative_time(0, 59_000), "just now");
    assert_eq!(format_relative_time(0, 60_000), "1 minute ago");
    assert_eq!(format_relative_time(0, 3 * HOUR), "3 hours ago");
    assert_eq!(format_relative_time(0, 24 * HOUR), "1 day ago");
    assert_eq!(format_relative_time(0, 65 * HOUR), "2 days ago");
}

/// The server's order is kept, an app the library does not hold is skipped, and every reason
/// has its kicker and action, an unknown one included (POL-07).
#[test]
fn the_rail_keeps_the_servers_order_and_words_each_reason() {
    let items = fake_items();
    let library = by_id(&items);
    let mut most = highlight(4, HighlightReason::MostPlayed);
    most.play_seconds = 41_220;
    let mut resume = highlight(1, HighlightReason::Resume);
    resume.last_played_at_unix_ms = Some(NOW_MS - 65 * HOUR);
    let gone = highlight(99, HighlightReason::Resume);
    let new = highlight(9, HighlightReason::RecentlyAdded);
    let odd = highlight(2, HighlightReason::Unknown("trending".into()));
    let cards = rail_cards(&[most, gone, resume, new, odd], &library, NOW_MS);
    let ids: Vec<Uuid> = cards.iter().map(|card| card.app_id).collect();
    assert_eq!(ids, [fake_id(4), fake_id(1), fake_id(9), fake_id(2)]);
    let words: Vec<(&str, Tone, &str)> = cards
        .iter()
        .map(|card| {
            (
                card.kicker.text.as_str(),
                card.kicker.tone,
                card.action.as_str(),
            )
        })
        .collect();
    assert_eq!(
        words,
        [
            (
                "Most played this week",
                Tone::Accent,
                "11.5 h on your server"
            ),
            (
                "Pick up where you left off",
                Tone::Accent,
                "Last played 2 days ago"
            ),
            ("Newly added", Tone::Info, "Ready to play"),
            ("In your library", Tone::Neutral, "Ready when you are"),
        ]
    );
    assert_eq!(cards[3].reason, "trending", "the reason verbatim");

    // No play time and no last play: the facts are not printed around.
    let cards = rail_cards(
        &[
            highlight(4, HighlightReason::MostPlayed),
            highlight(1, HighlightReason::Resume),
        ],
        &library,
        NOW_MS,
    );
    assert_eq!(cards[0].action, "Ready to play");
    assert_eq!(cards[1].action, "Ready to play");
}

/// A live session: its clock, its session, and a desktop's own words.
#[test]
fn a_live_card_resumes_and_a_desktop_is_returned_to() {
    let items = fake_items();
    let library = by_id(&items);
    let session = Uuid::from_u128(77);
    let mut live = highlight(1, HighlightReason::Live);
    live.session_id = Some(session);
    live.session_started_at_unix_ms = Some(NOW_MS - 24 * 60_000);
    let mut desktop = highlight(7, HighlightReason::Live);
    desktop.session_id = Some(session);
    let mut no_clock = highlight(2, HighlightReason::Live);
    no_clock.session_id = Some(session);
    let cards = rail_cards(&[live, desktop, no_clock], &library, NOW_MS);
    assert_eq!(cards[0].kicker.text, "Session live · 24 minutes");
    assert_eq!(cards[0].kicker.tone, Tone::Live);
    assert_eq!(cards[0].action, "Resume");
    assert_eq!(cards[0].session_id, Some(session));
    assert_eq!(
        (cards[1].kicker.text.as_str(), cards[1].action.as_str()),
        ("Running", "Jump to your desktop")
    );
    assert_eq!(cards[2].kicker.text, "Session live");
}

/// The rail earns its space: a library no larger than the rail shows none, unless a card is live.
#[test]
fn the_rail_shows_only_when_it_adds_something() {
    let items = fake_items();
    let library = by_id(&items);
    let cards = rail_cards(&fake_highlights(), &library, NOW_MS);
    assert!(show_rail(&cards, 14));
    assert!(!show_rail(&cards, 4), "every card is a tile already");
    assert!(!show_rail(&[], 14));
    let mut live = highlight(1, HighlightReason::Live);
    live.session_id = Some(Uuid::from_u128(1));
    let cards = rail_cards(&[live], &library, NOW_MS);
    assert!(show_rail(&cards, 1), "a live card is the one-press resume");
}

/// Jump back in: most recently played first, only titles the library holds, ten at most.
#[test]
fn jump_back_in_is_the_most_recently_played_ten() {
    let items = fake_items();
    let recent = jump_back(&items, &fake_history());
    let names: Vec<&str> = recent.iter().map(|(item, _)| item.name.as_str()).collect();
    assert_eq!(names, ["Rally Forever", "Copper Knights", "Night Train"]);

    let mut history: Vec<PlayHistoryEntry> = (1..=13)
        .map(|n| PlayHistoryEntry {
            app_id: fake_id(n),
            last_played_at_unix_ms: NOW_MS - n as i64 * HOUR,
            sessions: 1,
            total_seconds: 60,
        })
        .collect();
    history.push(PlayHistoryEntry {
        app_id: Uuid::from_u128(999),
        last_played_at_unix_ms: NOW_MS,
        sessions: 1,
        total_seconds: 60,
    });
    let recent = jump_back(&items, &history);
    assert_eq!(recent.len(), JUMP_BACK_SIZE);
    assert_eq!(
        recent[0].0.id,
        fake_id(1),
        "an app not in the library is left out"
    );
    assert_eq!(recent[9].0.id, fake_id(10));
}

/// Favourites: the hearts as the person sees them (a toggle still out included), by name.
#[test]
fn favourites_follow_the_optimistic_heart_and_sort_by_name() {
    let items = fake_items();
    let mut pending = HashMap::new();
    assert_eq!(
        favourites(&items, &pending)
            .iter()
            .map(|item| item.name.as_str())
            .collect::<Vec<_>>(),
        ["Night Train", "Rally Forever"]
    );
    pending.insert(
        fake_id(13),
        PendingFavourite {
            shown: true,
            seq: 1,
            answered_at: None,
        },
    );
    pending.insert(
        fake_id(1),
        PendingFavourite {
            shown: false,
            seq: 2,
            answered_at: None,
        },
    );
    assert_eq!(
        favourites(&items, &pending)
            .iter()
            .map(|item| item.name.as_str())
            .collect::<Vec<_>>(),
        ["Glass Harbor", "Night Train"]
    );
}

/// The fake server's Home: the first highlight is the hero (its hero crop and logo), then the
/// three rails in the web client's order.
#[test]
fn home_features_the_first_highlight_over_the_three_rails() {
    let library = library();
    let highlights = fake_highlights();
    let history = ready(fake_history());
    let home = page(
        &library,
        Highlights::Ready(&highlights),
        &history,
        &HashMap::new(),
    );
    assert!(home.settled);
    assert_eq!(home.apps, Some(14));
    let HeroPanel::Featured(featured) = &home.hero else {
        panic!("a featured hero: {:?}", home.hero);
    };
    assert_eq!(featured.app_id, fake_id(1));
    assert_eq!(featured.kicker.text, "Most played this week");
    assert_eq!(featured.action, "11.5 h on your server");
    assert_eq!(
        featured.art.as_ref().map(|art| art.as_str().to_owned()),
        Some("5737996b87dba570e1c21a768ab226b1ed7ce773831fd38c967ac8b8c8a4a27a.png".into()),
        "the wide hero crop, not the cover"
    );
    assert!(featured.logo.is_some());
    assert!(!featured.resume);
    let kinds: Vec<RailKind> = home.rails.iter().map(|rail| rail.kind).collect();
    assert_eq!(
        kinds,
        [RailKind::Highlights, RailKind::Recent, RailKind::Favourites]
    );
    let ids: Vec<&str> = home.rails.iter().map(|rail| rail.id.as_str()).collect();
    assert_eq!(ids, ["highlights", "recent", "favourites"]);
    let highlights = rail(&home, RailKind::Highlights).unwrap();
    assert_eq!(
        names(highlights),
        [
            "Rally Forever",
            "Copper Knights",
            "Frostline",
            "Glass Harbor"
        ]
    );
    assert_eq!(highlights.tiles[1].lines, ["Last played 2 days ago"]);
    let recent = rail(&home, RailKind::Recent).unwrap();
    assert_eq!(
        names(recent),
        ["Rally Forever", "Copper Knights", "Night Train"]
    );
    assert_eq!(recent.tiles[0].lines, ["today", "11 h"]);
    assert_eq!(recent.tiles[2].lines, ["last week", "1.1 h"]);
    let favourites = rail(&home, RailKind::Favourites).unwrap();
    assert_eq!(names(favourites), ["Night Train", "Rally Forever"]);
    assert_eq!(favourites.count, Some(2));
    assert!(home.has_foot());
}

/// Each section shows as soon as its data answers; skeletons until then; nothing settles until
/// every one has.
#[test]
fn home_shows_skeletons_until_each_section_answers() {
    let history = AccountResource::default();
    let pending = HashMap::new();
    let loading = page(
        &LibraryState::Loading,
        Highlights::Loading,
        &history,
        &pending,
    );
    assert_eq!(loading.hero, HeroPanel::Loading);
    assert!(loading.rails.iter().all(|rail| rail.loading));
    assert!(!loading.settled);
    assert!(!loading.has_foot());

    let library = library();
    let highlights = fake_highlights();
    let home = page(&library, Highlights::Ready(&highlights), &history, &pending);
    assert!(matches!(home.hero, HeroPanel::Featured(_)));
    assert!(rail(&home, RailKind::Recent).unwrap().loading);
    assert!(!home.settled);

    let home = page(
        &library,
        Highlights::Loading,
        &ready(fake_history()),
        &pending,
    );
    assert_eq!(home.hero, HeroPanel::Loading);
    assert!(rail(&home, RailKind::Highlights).unwrap().loading);
    assert!(!rail(&home, RailKind::Recent).unwrap().loading);

    // A refetch keeps the last answer on screen.
    let refetching = AccountResource {
        status: AccountStatus::Loading,
        value: Some(fake_history()),
        failure: None,
    };
    let home = page(
        &library,
        Highlights::Ready(&highlights),
        &refetching,
        &pending,
    );
    assert!(home.settled);
    assert_eq!(rail(&home, RailKind::Recent).unwrap().tiles.len(), 3);
}

/// Failures and empty answers hide their section (the web client's behaviour); the hero falls
/// back to "Game on"; a library that failed or is empty says so, with Retry for the failure.
#[test]
fn home_hides_what_failed_or_is_empty() {
    let pending = HashMap::new();
    let library = library();
    let failed = AccountResource {
        status: AccountStatus::Failed,
        value: None,
        failure: None::<PlayerProblem>,
    };
    let home = page(&library, Highlights::Failed, &failed, &pending);
    assert_eq!(home.hero, HeroPanel::Welcome);
    assert_eq!(
        home.rails.iter().map(|rail| rail.kind).collect::<Vec<_>>(),
        [RailKind::Favourites]
    );
    assert!(home.settled);
    // A refetch that failed keeps the last good history on screen.
    let refetch_failed = AccountResource {
        status: AccountStatus::Failed,
        value: Some(fake_history()),
        failure: None::<PlayerProblem>,
    };
    let home = page(&library, Highlights::Failed, &refetch_failed, &pending);
    assert_eq!(rail(&home, RailKind::Recent).unwrap().tiles.len(), 3);

    let unfavoured = LibraryState::Ready {
        items: fake_items()
            .into_iter()
            .map(|mut item| {
                item.favourite = false;
                item
            })
            .collect(),
        loaded_at_unix_ms: NOW_MS,
    };
    let home = page(
        &unfavoured,
        Highlights::Ready(&[]),
        &ready(Vec::new()),
        &pending,
    );
    assert_eq!(home.hero, HeroPanel::Welcome);
    assert!(home.rails.is_empty());
    assert!(home.has_foot());

    let home = page(
        &LibraryState::Failed,
        Highlights::Failed,
        &AccountResource::default(),
        &pending,
    );
    assert_eq!(home.hero, HeroPanel::None);
    assert!(home.retry);
    assert_eq!(
        home.status.as_deref(),
        Some("The library could not be loaded.")
    );
    let empty = LibraryState::Ready {
        items: Vec::new(),
        loaded_at_unix_ms: NOW_MS,
    };
    let home = page(&empty, Highlights::Ready(&[]), &ready(Vec::new()), &pending);
    assert_eq!(home.status.as_deref(), Some("This account has no apps."));
    assert!(!home.retry);
    assert!(!home.has_foot());
}

/// The geometry the view draws and the focus moves scroll by.
#[test]
fn the_layout_stacks_the_sections_and_windows_the_rails() {
    let library = library();
    let highlights = fake_highlights();
    let home = page(
        &library,
        Highlights::Ready(&highlights),
        &ready(fake_history()),
        &HashMap::new(),
    );
    let stage = crate::design::stage_height(crate::design::Stage::Home, 700.0);
    let layout = HomeLayout::of(&home, stage);
    assert_eq!(
        layout.hero,
        Some(Span {
            top: 0.0,
            height: stage
        })
    );
    assert_eq!(layout.rails.len(), 3);
    assert_eq!(layout.rails[0].top, stage + SECTION_GAP);
    assert_eq!(
        layout.rails[1].top,
        layout.rails[0].top + RailKind::Highlights.height() + SECTION_GAP
    );
    let foot = layout.foot.expect("a foot");
    assert_eq!(layout.height, foot.top + FOOT_H);

    assert_eq!(tiles_near(50, 0.0, 0.0), 0..8, "before any layout");
    let step = TILE_W + TILE_GAP;
    assert_eq!(tiles_visible(50, 0.0, 3.0 * step), 0..3);
    assert_eq!(tiles_near(50, 10.0 * step, 3.0 * step), 7..16);
    assert_eq!(tiles_near(5, 0.0, 10.0 * step), 0..5);
    assert_eq!(track_width(3), 3.0 * TILE_W + 2.0 * TILE_GAP);
    assert_eq!(track_width(0), 0.0);
}

#[test]
fn a_tile_kicker_is_the_short_form_of_the_stage_kicker() {
    let card = |reason: &str, text: &str| RailCard {
        app_id: fake_id(1),
        reason: reason.to_owned(),
        kicker: Kicker {
            tone: Tone::Accent,
            text: text.to_owned(),
        },
        action: String::new(),
        session_id: None,
    };
    let short = |reason, text| tile_kicker(&card(reason, text)).text;
    assert_eq!(short("most_played", "Most played this week"), "Most played");
    assert_eq!(short("resume", "Pick up where you left off"), "Continue");
    assert_eq!(short("recently_added", "Newly added"), "New");
    assert_eq!(short("live", "Session live · 12 min"), "Live");
    assert_eq!(short("live", "Running"), "Running");
    assert_eq!(short("someday", "In your library"), "In library");
    // Every short form fits one tile line: at most 12 characters.
    for (reason, text) in [("most_played", ""), ("resume", ""), ("someday", "")] {
        assert!(short(reason, text).len() <= 12);
    }
    assert_eq!(tile_kicker(&card("resume", "x")).tone, Tone::Accent);
}

// --- server-owned Home layout (amendment 101) --------------------------------------------------

use quasar_client_core::player::HomeSection;

#[test]
fn server_layout_follows_server_order_and_titles() {
    let library = library();
    let highlights = fake_highlights();
    let history = ready(fake_history());
    let layout = HomeLayoutState::Ready(vec![
        section(
            "favs",
            HomeSectionKind::Favourites,
            "Pinned favourites",
            true,
        ),
        section("recent", HomeSectionKind::JumpBackIn, "Keep playing", true),
        section("picks", HomeSectionKind::Highlights, "Staff picks", true),
    ]);
    let home = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &history,
        &layout,
        &HashMap::new(),
        None,
    );
    let summary: Vec<(RailKind, &str)> = home
        .rails
        .iter()
        .map(|rail| (rail.kind, rail.title.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            (RailKind::Favourites, "Pinned favourites"),
            (RailKind::Recent, "Keep playing"),
            (RailKind::Highlights, "Staff picks"),
        ]
    );
    assert!(home.settled);
}

#[test]
fn server_layout_skips_disabled_sections_unknown_kinds_and_ignores_params() {
    let library = library();
    let highlights = fake_highlights();
    let history = ready(fake_history());
    // Direct shell handling of disabled + unknown kind.
    let layout = HomeLayoutState::Ready(vec![
        section("disabled_favs", HomeSectionKind::Favourites, "Off", false),
        section(
            "future",
            HomeSectionKind::Unknown("curated_collection".into()),
            "Curated",
            true,
        ),
        section(
            "recent",
            HomeSectionKind::JumpBackIn,
            "Recently played",
            true,
        ),
    ]);
    let home = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &history,
        &layout,
        &HashMap::new(),
        None,
    );
    let summary: Vec<(RailKind, &str)> = home
        .rails
        .iter()
        .map(|rail| (rail.kind, rail.title.as_str()))
        .collect();
    assert_eq!(summary, [(RailKind::Recent, "Recently played")]);
    assert!(
        !home.rails.iter().any(|rail| rail.kind == RailKind::Related),
        "server layout never adds unlisted sections"
    );

    // Round-trip through core's lenient parser with unknown `params` and a malformed section.
    let raw = serde_json::json!({
        "source": "admin",
        "sections": [
            { "id": "future", "kind": "curated", "title": "Curated", "enabled": true, "params": { "limit": 5 } },
            { "id": "broken" },
            { "id": "favs", "kind": "favourites", "title": "Saved", "enabled": true, "params": { "sort": "recent" } }
        ]
    });
    let parsed = quasar_client_core::player::parse_home_layout(&raw).expect("lenient parse");
    let home = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &history,
        &HomeLayoutState::Ready(parsed),
        &HashMap::new(),
        None,
    );
    assert_eq!(
        home.rails
            .iter()
            .map(|r| (r.kind, r.title.as_str()))
            .collect::<Vec<_>>(),
        [(RailKind::Favourites, "Saved")]
    );
}

#[test]
fn server_layout_renders_repeated_kinds_by_section_id_and_skips_repeated_highlights() {
    use std::collections::HashSet;

    use crate::elements::{self, Target};
    use crate::model::spatial::{Direction, Region};

    let library = library();
    let highlights = fake_highlights();
    let history = ready(fake_history());
    let layout = HomeLayoutState::Ready(vec![
        // Disabled occurrences never block a later enabled occurrence.
        section(
            "favs_off",
            HomeSectionKind::Favourites,
            "Hidden favs",
            false,
        ),
        section("favs_1", HomeSectionKind::Favourites, "First favs", true),
        section(
            "recent_1",
            HomeSectionKind::JumpBackIn,
            "First recent",
            true,
        ),
        section("favs_2", HomeSectionKind::Favourites, "Second favs", true),
        section(
            "recent_2",
            HomeSectionKind::JumpBackIn,
            "Second recent",
            true,
        ),
        section("h_off", HomeSectionKind::Highlights, "Hidden picks", false),
        section("h_1", HomeSectionKind::Highlights, "First picks", true),
        section("h_2", HomeSectionKind::Highlights, "Second picks", true),
    ]);
    let home = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &history,
        &layout,
        &HashMap::new(),
        None,
    );
    let summary: Vec<(&str, RailKind, &str)> = home
        .rails
        .iter()
        .map(|rail| (rail.id.as_str(), rail.kind, rail.title.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            ("favs_1", RailKind::Favourites, "First favs"),
            ("recent_1", RailKind::Recent, "First recent"),
            ("favs_2", RailKind::Favourites, "Second favs"),
            ("recent_2", RailKind::Recent, "Second recent"),
            ("h_1", RailKind::Highlights, "First picks"),
        ]
    );

    // Every emitted element id is unique, decodes, round-trips, and follows drawn order.
    let screen = home_frame(home.clone());
    let listed = elements::elements(&screen);
    let mut seen = HashSet::new();
    for element in &listed {
        assert!(
            seen.insert(element.id.clone()),
            "duplicate element id: {}",
            element.id
        );
        let target =
            Target::parse(&element.id).unwrap_or_else(|| panic!("{} failed to decode", element.id));
        match target {
            Target::HomeTile(rail, id) => assert_eq!(rail.open_id(id), element.id),
            Target::HomeTileLaunch(rail, id) => assert_eq!(rail.launch_id(id), element.id),
            _ => {}
        }
    }
    let ids: Vec<&str> = listed.iter().map(|e| e.id.as_str()).collect();
    let expected_prefixes = [
        "home.favs_1.",
        "home.recent_1.",
        "home.favs_2.",
        "home.recent_2.",
        "home.h_1.",
    ];
    let positions: Vec<usize> = expected_prefixes
        .iter()
        .map(|prefix| {
            ids.iter()
                .position(|id| id.starts_with(prefix))
                .unwrap_or_else(|| panic!("missing elements for {prefix}: {ids:?}"))
        })
        .collect();
    for pair in positions.windows(2) {
        assert!(pair[0] < pair[1], "drawn order violated: {positions:?}");
    }
    assert!(
        !ids.iter().any(|id| id.starts_with("home.h_2.")),
        "repeated highlights must be skipped: {ids:?}"
    );

    // D-pad / focus-map rows (`home_spots`) follow the exact drawn order.
    let map = elements::focus_map(&screen);
    let content_rows: Vec<Vec<&str>> = (0..6u16)
        .map(|row| {
            map.spots
                .iter()
                .filter(|spot| spot.region == Region::Content && spot.row == row)
                .map(|spot| spot.id.as_str())
                .collect()
        })
        .collect();
    for (row_idx, rail) in home.rails.iter().enumerate() {
        let expected: Vec<String> = rail
            .tiles
            .iter()
            .map(|tile| elements::rail_tile(rail, tile.app_id))
            .collect();
        let expected_refs: Vec<&str> = expected.iter().map(String::as_str).collect();
        assert_eq!(content_rows[row_idx], expected_refs, "row {row_idx}");
    }
    assert_eq!(content_rows[5], vec![elements::HOME_OPEN_LIBRARY]);

    // Stepping Down from the nav walks every repeated rail row in order to the foot.
    let mut at = elements::NAV_HOME;
    for rail in &home.rails {
        let next = map
            .step(Some(at), Direction::Down)
            .expect("next rail row on Down");
        let first_tile = elements::rail_tile(rail, rail.tiles[0].app_id);
        assert_eq!(next, first_tile);
        at = next;
    }
    assert_eq!(
        map.step(Some(at), Direction::Down),
        Some(elements::HOME_OPEN_LIBRARY)
    );

    // Leading repeated highlights: hero features first highlight and the rail is drawn once.
    let leading_repeat = HomeLayoutState::Ready(vec![
        section("picks_a", HomeSectionKind::Highlights, "Picks A", true),
        section("picks_b", HomeSectionKind::Highlights, "Picks B", true),
    ]);
    let home = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &history,
        &leading_repeat,
        &HashMap::new(),
        None,
    );
    assert!(matches!(home.hero, HeroPanel::Featured(_)));
    assert_eq!(
        home.rails
            .iter()
            .map(|r| (r.id.as_str(), r.title.as_str()))
            .collect::<Vec<_>>(),
        [("picks_a", "Picks A")]
    );
}

#[test]
fn server_layout_odd_and_reserved_section_ids_produce_valid_unique_element_ids() {
    use std::collections::HashSet;

    use crate::elements::{self, Target};
    use crate::model::spatial::Region;

    let library = library();
    let highlights = fake_highlights();
    let history = ready(fake_history());
    let layout = HomeLayoutState::Ready(vec![
        section("My.Favs! / 1", HomeSectionKind::Favourites, "Odd 1", true),
        section("my-favs-1", HomeSectionKind::Favourites, "Collision", true),
        section("hero", HomeSectionKind::JumpBackIn, "Reserved hero", true),
        section(
            "open-library",
            HomeSectionKind::JumpBackIn,
            "Reserved foot",
            true,
        ),
        section("retry", HomeSectionKind::Favourites, "Reserved retry", true),
        section(
            "related",
            HomeSectionKind::Favourites,
            "Reserved related",
            true,
        ),
        section("...", HomeSectionKind::JumpBackIn, "Dots only", true),
        section("", HomeSectionKind::Favourites, "Empty", true),
        section("café.π", HomeSectionKind::JumpBackIn, "Unicode", true),
    ]);
    let home = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &history,
        &layout,
        &HashMap::new(),
        None,
    );
    assert_eq!(home.rails.len(), 9);
    let mut rail_ids = HashSet::new();
    for rail in &home.rails {
        assert!(
            elements::is_valid_home_rail_id(&rail.id),
            "invalid rail id: {}",
            rail.id
        );
        assert!(
            rail_ids.insert(rail.id.clone()),
            "duplicate rail id: {}",
            rail.id
        );
    }

    let screen = home_frame(home.clone());
    let listed = elements::elements(&screen);
    let mut seen = HashSet::new();
    for element in &listed {
        assert!(
            seen.insert(element.id.clone()),
            "duplicate element id: {}",
            element.id
        );
        let target =
            Target::parse(&element.id).unwrap_or_else(|| panic!("{} did not decode", element.id));
        match target {
            Target::HomeTile(rail, id) => assert_eq!(rail.open_id(id), element.id),
            Target::HomeTileLaunch(rail, id) => assert_eq!(rail.launch_id(id), element.id),
            _ => {}
        }
    }

    let map = elements::focus_map(&screen);
    for (row, rail) in home.rails.iter().enumerate() {
        let row_ids: Vec<&str> = map
            .spots
            .iter()
            .filter(|spot| spot.region == Region::Content && spot.row == row as u16)
            .map(|spot| spot.id.as_str())
            .collect();
        let expected: Vec<String> = rail
            .tiles
            .iter()
            .map(|tile| elements::rail_tile(rail, tile.app_id))
            .collect();
        let expected_refs: Vec<&str> = expected.iter().map(String::as_str).collect();
        assert_eq!(row_ids, expected_refs, "row {row}");
    }
}

#[test]
fn loading_layout_without_kept_layout_draws_built_in_home_unsettled() {
    let library = library();
    let highlights = fake_highlights();
    let history = ready(fake_history());
    let pending = HashMap::new();

    let loading = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &history,
        &HomeLayoutState::Loading,
        &pending,
        None,
    );
    assert!(
        !loading.settled,
        "Home stays unsettled until GET /v1/me/home answers"
    );
    assert!(
        matches!(loading.hero, HeroPanel::Featured(_)),
        "draws built-in hero, not skeleton: {:?}",
        loading.hero
    );
    assert_eq!(
        loading
            .rails
            .iter()
            .map(|r| (r.id.as_str(), r.kind, r.title.as_str(), r.loading))
            .collect::<Vec<_>>(),
        [
            ("highlights", RailKind::Highlights, "Highlights", false),
            ("recent", RailKind::Recent, "Jump back in", false),
            ("favourites", RailKind::Favourites, "Favourites", false),
        ]
    );

    // While Highlights are still loading too, Favourites already renders beside the Highlights
    // skeleton (matching built-in Home rather than a fixed two-rail skeleton).
    let partial = page_with_layout(
        &library,
        Highlights::Loading,
        &history,
        &HomeLayoutState::Loading,
        &pending,
        None,
    );
    assert!(!partial.settled);
    assert_eq!(partial.hero, HeroPanel::Loading);
    assert_eq!(
        partial
            .rails
            .iter()
            .map(|r| (r.id.as_str(), r.kind, r.loading))
            .collect::<Vec<_>>(),
        [
            ("highlights", RailKind::Highlights, true),
            ("recent", RailKind::Recent, false),
            ("favourites", RailKind::Favourites, false),
        ]
    );
}

#[test]
fn home_ui_keeps_last_ready_layout_only_while_loading() {
    let saved = HomeLayoutState::Ready(vec![section(
        "favs",
        HomeSectionKind::Favourites,
        "Pinned",
        true,
    )]);
    let ui = HomeUi {
        last_layout: Some(saved.clone()),
        ..HomeUi::default()
    };
    assert_eq!(
        ui.layout(&HomeLayoutState::Loading),
        &saved,
        "Loading keeps the last Ready layout"
    );
    assert_eq!(
        ui.layout(&HomeLayoutState::Unloaded),
        &HomeLayoutState::Unloaded,
        "Unloaded (sign-in/out reset) falls back to built-in"
    );
    assert_eq!(
        ui.layout(&HomeLayoutState::Failed),
        &HomeLayoutState::Failed,
        "Failed falls back to built-in (amendment 101 rule 4)"
    );
    assert_eq!(
        ui.layout(&HomeLayoutState::Unavailable),
        &HomeLayoutState::Unavailable,
        "Unavailable (404) falls back to built-in"
    );
    let fresh = HomeLayoutState::Ready(vec![section(
        "recent",
        HomeSectionKind::JumpBackIn,
        "Recent",
        true,
    )]);
    assert_eq!(ui.layout(&fresh), &fresh);
}

#[test]
fn unavailable_404_and_failed_5xx_fall_back_to_the_built_in_home() {
    let library = library();
    let highlights = fake_highlights();
    let history = ready(fake_history());
    let pending = HashMap::new();
    let unloaded = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &history,
        &HomeLayoutState::Unloaded,
        &pending,
        None,
    );
    let unavailable = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &history,
        &HomeLayoutState::Unavailable,
        &pending,
        None,
    );
    let failed = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &history,
        &HomeLayoutState::Failed,
        &pending,
        None,
    );
    assert_eq!(unavailable, unloaded);
    assert_eq!(failed, unloaded);
    assert!(matches!(unavailable.hero, HeroPanel::Featured(_)));
    assert_eq!(
        unavailable
            .rails
            .iter()
            .map(|r| (r.id.as_str(), r.kind, r.title.as_str()))
            .collect::<Vec<_>>(),
        [
            ("highlights", RailKind::Highlights, "Highlights"),
            ("recent", RailKind::Recent, "Jump back in"),
            ("favourites", RailKind::Favourites, "Favourites"),
        ]
    );
}

#[test]
fn empty_server_layout_shows_no_rails_with_welcome_hero_and_foot() {
    let library = library();
    let highlights = fake_highlights();
    let history = ready(fake_history());
    let pending = HashMap::new();

    for layout in [
        HomeLayoutState::Ready(Vec::new()),
        HomeLayoutState::Ready(vec![
            section("off", HomeSectionKind::Highlights, "Off", false),
            section(
                "unknown",
                HomeSectionKind::Unknown("future".into()),
                "Future",
                true,
            ),
        ]),
    ] {
        let home = page_with_layout(
            &library,
            Highlights::Ready(&highlights),
            &history,
            &layout,
            &pending,
            None,
        );
        assert_eq!(home.hero, HeroPanel::Welcome);
        assert!(home.rails.is_empty());
        assert!(home.has_foot(), "Browse the library stays reachable");
        assert!(home.settled);
    }
}

#[test]
fn hero_features_first_highlight_only_when_highlights_is_first_shown_section() {
    let library = library();
    let highlights = fake_highlights();
    let history = ready(fake_history());
    let pending = HashMap::new();

    // Highlights is second (after Favourites): neutral Welcome hero, Highlights rail drawn second.
    let layout = HomeLayoutState::Ready(vec![
        section("favs", HomeSectionKind::Favourites, "Saved", true),
        section("picks", HomeSectionKind::Highlights, "Staff picks", true),
    ]);
    let home = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &history,
        &layout,
        &pending,
        None,
    );
    assert_eq!(home.hero, HeroPanel::Welcome);
    assert_eq!(
        home.rails.iter().map(|r| r.kind).collect::<Vec<_>>(),
        [RailKind::Favourites, RailKind::Highlights]
    );

    // Even while Highlights is loading in second position, the hero stays Welcome (not Loading).
    let loading = page_with_layout(
        &library,
        Highlights::Loading,
        &history,
        &layout,
        &pending,
        None,
    );
    assert_eq!(loading.hero, HeroPanel::Welcome);
    assert!(!loading.settled);
    assert!(rail(&loading, RailKind::Highlights).unwrap().loading);
    assert_eq!(
        rail(&loading, RailKind::Highlights).unwrap().title,
        "Staff picks"
    );

    // Jump back in is first in the layout but has empty content: Highlights is still second
    // ("shown" in amendment 101 means enabled and known, regardless of empty content), so hero is
    // Welcome.
    let empty_first = HomeLayoutState::Ready(vec![
        section("recent", HomeSectionKind::JumpBackIn, "Recent", true),
        section("picks", HomeSectionKind::Highlights, "Staff picks", true),
    ]);
    let home = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &ready(Vec::new()),
        &empty_first,
        &pending,
        None,
    );
    assert_eq!(home.hero, HeroPanel::Welcome);
    assert_eq!(
        home.rails.iter().map(|r| r.kind).collect::<Vec<_>>(),
        [RailKind::Highlights]
    );

    // Disabled and unknown sections before Highlights are skipped, so Highlights IS the first
    // shown section and the hero features its first card.
    let leading_after_skips = HomeLayoutState::Ready(vec![
        section("off", HomeSectionKind::Favourites, "Off", false),
        section(
            "future",
            HomeSectionKind::Unknown("curated".into()),
            "Curated",
            true,
        ),
        section("picks", HomeSectionKind::Highlights, "Staff picks", true),
    ]);
    let home = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &history,
        &leading_after_skips,
        &pending,
        None,
    );
    assert!(matches!(home.hero, HeroPanel::Featured(_)));

    // An active live session still leads on the hero even when highlights is absent.
    let live = LiveSession {
        session_id: Uuid::from_u128(0x5e55),
        app_id: fake_id(1),
        started_at_unix_ms: Some(NOW_MS - 12 * 60_000),
    };
    let home = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &history,
        &HomeLayoutState::Ready(vec![section(
            "favs",
            HomeSectionKind::Favourites,
            "Saved",
            true,
        )]),
        &pending,
        Some(live),
    );
    assert!(matches!(
        home.hero,
        HeroPanel::Featured(Featured { resume: true, .. })
    ));
}

#[test]
fn server_layout_fixture_emits_elements_and_spots_in_server_order() {
    use crate::model::spatial::{Direction, Region};

    let fixture = crate::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == "home-server-layout")
        .expect("home-server-layout fixture");
    let elements = crate::elements::elements(&fixture.screen);
    let ids: Vec<&str> = elements.iter().map(|e| e.id.as_str()).collect();
    assert!(
        !ids.contains(&crate::elements::HOME_HERO_LAUNCH),
        "Welcome hero has no hero launch button: {ids:?}"
    );
    let first_fav = ids
        .iter()
        .position(|id| id.starts_with("home.pinned_favs."))
        .expect("pinned_favs tiles");
    let first_highlight = ids
        .iter()
        .position(|id| id.starts_with("home.featured_picks."))
        .expect("featured_picks tiles");
    assert!(
        first_fav < first_highlight,
        "favourites must precede highlights per server layout: {ids:?}"
    );
    assert!(
        !ids.iter()
            .any(|id| id.starts_with("home.disabled_recent.") || id.starts_with("home.recent.")),
        "disabled jump_back_in must not emit elements: {ids:?}"
    );

    // D-pad rows (`home_spots`) follow the drawn order: pinned_favs on row 0, featured_picks on
    // row 1, and Browse the library on row 2.
    let map = crate::elements::focus_map(&fixture.screen);
    let row = |n: u16| -> Vec<&str> {
        map.spots
            .iter()
            .filter(|spot| spot.region == Region::Content && spot.row == n)
            .map(|spot| spot.id.as_str())
            .collect()
    };
    let row0 = row(0);
    let row1 = row(1);
    let row2 = row(2);
    assert!(!row0.is_empty());
    assert!(
        row0.iter().all(|id| id.starts_with("home.pinned_favs.")),
        "row 0 should be pinned_favs: {row0:?}"
    );
    assert!(!row1.is_empty());
    assert!(
        row1.iter().all(|id| id.starts_with("home.featured_picks.")),
        "row 1 should be featured_picks: {row1:?}"
    );
    assert_eq!(row2, vec![crate::elements::HOME_OPEN_LIBRARY]);
    assert!(row(3).is_empty(), "no extra rows under the foot");
    assert_eq!(
        map.step(Some(crate::elements::NAV_HOME), Direction::Down),
        Some(row0[0])
    );
    assert_eq!(map.step(Some(row0[0]), Direction::Down), Some(row1[0]));
    assert_eq!(
        map.step(Some(row1[0]), Direction::Down),
        Some(crate::elements::HOME_OPEN_LIBRARY)
    );
}

fn small_library_without_favourites() -> LibraryState {
    LibraryState::Ready {
        items: fake_items()
            .into_iter()
            .take(3)
            .map(|mut item| {
                item.favourite = false;
                item
            })
            .collect(),
        loaded_at_unix_ms: NOW_MS,
    }
}

fn small_highlights() -> Vec<HighlightItem> {
    vec![
        highlight(1, HighlightReason::MostPlayed),
        highlight(2, HighlightReason::Resume),
        highlight(3, HighlightReason::RecentlyAdded),
    ]
}

#[test]
fn server_layout_non_leading_highlights_shows_on_small_library() {
    let library = small_library_without_favourites();
    let highlights = small_highlights();
    let history = ready(fake_history());
    let layout = HomeLayoutState::Ready(vec![
        section("favs", HomeSectionKind::Favourites, "Pinned", true),
        section("picks", HomeSectionKind::Highlights, "Staff picks", true),
        section("recent", HomeSectionKind::JumpBackIn, "Keep playing", true),
    ]);
    let home = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &history,
        &layout,
        &HashMap::new(),
        None,
    );
    assert_eq!(home.hero, HeroPanel::Welcome);
    let summary: Vec<(&str, RailKind, &str)> = home
        .rails
        .iter()
        .map(|r| (r.id.as_str(), r.kind, r.title.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            ("picks", RailKind::Highlights, "Staff picks"),
            ("recent", RailKind::Recent, "Keep playing"),
        ]
    );
    let picks = rail(&home, RailKind::Highlights).expect("highlights rail drawn");
    assert_eq!(
        names(picks),
        ["Rally Forever", "Orbital Garden", "Night Train"]
    );
}

#[test]
fn built_in_home_hides_highlights_rail_on_small_library() {
    let library = small_library_without_favourites();
    let highlights = small_highlights();
    let played = |n: u128, hours_ago: i64| PlayHistoryEntry {
        app_id: fake_id(n),
        last_played_at_unix_ms: NOW_MS - hours_ago * HOUR,
        sessions: 1,
        total_seconds: 600,
    };
    let history = ready(vec![played(2, 1), played(3, 2)]);
    let home = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &history,
        &HomeLayoutState::Unavailable,
        &HashMap::new(),
        None,
    );
    let HeroPanel::Featured(featured) = &home.hero else {
        panic!("expected featured hero on built-in Home: {:?}", home.hero);
    };
    assert_eq!(featured.app_id, fake_id(1));
    assert!(
        rail(&home, RailKind::Highlights).is_none(),
        "show_rail hides highlights rail when every highlighted title after the staged one is on Jump back in"
    );
    assert!(rail(&home, RailKind::Recent).is_some());
}

#[test]
fn server_layout_non_leading_highlights_with_zero_cards_omits_rail() {
    let library = library();
    let history = ready(fake_history());
    let layout = HomeLayoutState::Ready(vec![
        section("favs", HomeSectionKind::Favourites, "Saved", true),
        section("picks", HomeSectionKind::Highlights, "Staff picks", true),
        section("recent", HomeSectionKind::JumpBackIn, "Keep playing", true),
    ]);
    let home = page_with_layout(
        &library,
        Highlights::Ready(&[]),
        &history,
        &layout,
        &HashMap::new(),
        None,
    );
    assert_eq!(home.hero, HeroPanel::Welcome);
    assert!(rail(&home, RailKind::Highlights).is_none());
    let summary: Vec<(&str, RailKind, &str)> = home
        .rails
        .iter()
        .map(|r| (r.id.as_str(), r.kind, r.title.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            ("favs", RailKind::Favourites, "Saved"),
            ("recent", RailKind::Recent, "Keep playing"),
        ]
    );
}

#[test]
fn server_layout_leading_highlights_keeps_show_rail_only_while_every_title_stays_reachable() {
    let library = small_library_without_favourites();
    let highlights = small_highlights();
    let history = ready(fake_history());
    let layout = HomeLayoutState::Ready(vec![
        section("picks", HomeSectionKind::Highlights, "Staff picks", true),
        section("recent", HomeSectionKind::JumpBackIn, "Keep playing", true),
    ]);

    // Small library, non-live cards, and every highlighted title after the featured one has a
    // tile in another drawn rail (Keep playing holds 2 and 3): show_rail hides the rail, as
    // built-in Home does, and nothing highlighted is lost from Home.
    let played = |n: u128, hours_ago: i64| PlayHistoryEntry {
        app_id: fake_id(n),
        last_played_at_unix_ms: NOW_MS - hours_ago * HOUR,
        sessions: 1,
        total_seconds: 600,
    };
    let covering = ready(vec![played(2, 1), played(3, 2)]);
    let home = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &covering,
        &layout,
        &HashMap::new(),
        None,
    );
    let HeroPanel::Featured(featured) = &home.hero else {
        panic!(
            "expected featured hero when highlights leads: {:?}",
            home.hero
        );
    };
    assert_eq!(featured.app_id, fake_id(1));
    assert!(
        rail(&home, RailKind::Highlights).is_none(),
        "leading highlights keeps show_rail when every highlighted title is reachable"
    );
    let summary: Vec<(&str, RailKind, &str)> = home
        .rails
        .iter()
        .map(|r| (r.id.as_str(), r.kind, r.title.as_str()))
        .collect();
    assert_eq!(summary, [("recent", RailKind::Recent, "Keep playing")]);

    // Same, but Keep playing lacks title 2 (history holds 1 and 3): hiding the rail would drop
    // a highlighted title from Home, so it is drawn, first, in the server's position.
    let home = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &history,
        &layout,
        &HashMap::new(),
        None,
    );
    assert!(matches!(home.hero, HeroPanel::Featured(_)));
    let summary: Vec<(&str, RailKind, &str)> = home
        .rails
        .iter()
        .map(|r| (r.id.as_str(), r.kind, r.title.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            ("picks", RailKind::Highlights, "Staff picks"),
            ("recent", RailKind::Recent, "Keep playing"),
        ]
    );

    // No other drawn rail at all (the seat's case): every card after the featured one would
    // be unreachable, so the rail is drawn.
    let alone = HomeLayoutState::Ready(vec![
        section("picks", HomeSectionKind::Highlights, "Staff picks", true),
        section("favs", HomeSectionKind::Favourites, "Saved", true),
    ]);
    let home = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &ready(Vec::new()),
        &alone,
        &HashMap::new(),
        None,
    );
    assert!(matches!(home.hero, HeroPanel::Featured(_)));
    let picks = rail(&home, RailKind::Highlights).expect("no highlighted title is dropped");
    assert_eq!(
        picks.tiles.iter().map(|t| t.app_id).collect::<Vec<_>>(),
        [fake_id(1), fake_id(2), fake_id(3)]
    );
    assert_eq!(home.rails.len(), 1, "favourites is empty, so only the rail");

    // A live session on title 2 takes the stage (not the rail's first card). Keep playing covers
    // 2 and 3, so title 1 would be on neither the stage nor a rail: the rail is drawn.
    let live = LiveSession {
        session_id: Uuid::from_u128(78),
        app_id: fake_id(2),
        started_at_unix_ms: Some(NOW_MS - HOUR),
    };
    let home = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &covering,
        &layout,
        &HashMap::new(),
        Some(live),
    );
    let HeroPanel::Featured(featured) = &home.hero else {
        panic!("a live session takes the stage: {:?}", home.hero);
    };
    assert_eq!(featured.app_id, fake_id(2));
    assert!(
        rail(&home, RailKind::Highlights).is_some(),
        "title 1 must stay reachable when the live session holds the stage"
    );

    // Live card on the same small library: show_rail keeps the rail as a one-press resume.
    let mut live = highlight(1, HighlightReason::Live);
    live.session_id = Some(Uuid::from_u128(77));
    let home_live = page_with_layout(
        &library,
        Highlights::Ready(&[live]),
        &history,
        &layout,
        &HashMap::new(),
        None,
    );
    assert!(matches!(home_live.hero, HeroPanel::Featured(_)));
    let picks = rail(&home_live, RailKind::Highlights).expect("live card shows leading rail");
    assert_eq!(picks.id, "picks");
    assert_eq!(picks.title, "Staff picks");

    // Larger library with leading highlights: stage features first card and the rail is drawn.
    let big_library = self::library();
    let big_highlights = fake_highlights();
    let home_big = page_with_layout(
        &big_library,
        Highlights::Ready(&big_highlights),
        &history,
        &layout,
        &HashMap::new(),
        None,
    );
    assert!(matches!(home_big.hero, HeroPanel::Featured(_)));
    let picks = rail(&home_big, RailKind::Highlights).expect("larger library shows leading rail");
    assert_eq!(picks.id, "picks");
    assert_eq!(picks.title, "Staff picks");
}

#[test]
fn built_in_home_small_library_keeps_highlights_rail_when_titles_are_unreachable() {
    let library = small_library_without_favourites();
    let highlights = small_highlights();
    let empty_history = ready(Vec::new());
    let pending = HashMap::new();

    for (layout, expect_settled) in [
        (HomeLayoutState::Unavailable, true),
        (HomeLayoutState::Failed, true),
        (HomeLayoutState::Unloaded, true),
        (HomeLayoutState::Loading, false),
    ] {
        let home = page_with_layout(
            &library,
            Highlights::Ready(&highlights),
            &empty_history,
            &layout,
            &pending,
            None,
        );
        assert_eq!(home.settled, expect_settled, "layout {layout:?}");
        let HeroPanel::Featured(featured) = &home.hero else {
            panic!("expected featured hero for {layout:?}: {:?}", home.hero);
        };
        assert_eq!(featured.app_id, fake_id(1), "layout {layout:?}");
        let picks = rail(&home, RailKind::Highlights).unwrap_or_else(|| {
            panic!("highlights rail must stay drawn when titles 2..3 are unreachable ({layout:?})")
        });
        assert_eq!(picks.id, "highlights", "layout {layout:?}");
        assert_eq!(picks.title, "Highlights", "layout {layout:?}");
        assert_eq!(
            picks.tiles.iter().map(|t| t.app_id).collect::<Vec<_>>(),
            [fake_id(1), fake_id(2), fake_id(3)],
            "layout {layout:?}"
        );
        assert_eq!(home.rails.len(), 1, "layout {layout:?}");
    }
}

#[test]
fn built_in_home_small_library_live_session_keeps_stage_title_reachable() {
    let library = small_library_without_favourites();
    let highlights = small_highlights();
    let played = |n: u128, hours_ago: i64| PlayHistoryEntry {
        app_id: fake_id(n),
        last_played_at_unix_ms: NOW_MS - hours_ago * HOUR,
        sessions: 1,
        total_seconds: 600,
    };
    let covering = ready(vec![played(2, 1), played(3, 2)]);
    let pending = HashMap::new();

    // Live session on title 2 takes the stage; Jump back in covers 2 and 3, so title 1 has no
    // tile on any other rail and the Highlights rail must stay drawn (first).
    let live = LiveSession {
        session_id: Uuid::from_u128(78),
        app_id: fake_id(2),
        started_at_unix_ms: Some(NOW_MS - HOUR),
    };
    let home = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &covering,
        &HomeLayoutState::Unavailable,
        &pending,
        Some(live),
    );
    let HeroPanel::Featured(featured) = &home.hero else {
        panic!("expected live featured hero: {:?}", home.hero);
    };
    assert_eq!(featured.app_id, fake_id(2));
    assert!(featured.resume);
    let kinds: Vec<RailKind> = home.rails.iter().map(|r| r.kind).collect();
    assert_eq!(
        kinds,
        [RailKind::Highlights, RailKind::Recent],
        "title 1 must stay reachable via Highlights when the live session takes the stage"
    );
    let picks = rail(&home, RailKind::Highlights).expect("highlights rail drawn");
    assert_eq!(
        picks.tiles.iter().map(|t| t.app_id).collect::<Vec<_>>(),
        [fake_id(1), fake_id(2), fake_id(3)]
    );

    // Contrast: no live session, same history covering 2 and 3. Stage features title 1, every
    // other highlighted title is on Jump back in, so small-library suppression hides the rail.
    let home_no_live = page_with_layout(
        &library,
        Highlights::Ready(&highlights),
        &covering,
        &HomeLayoutState::Unavailable,
        &pending,
        None,
    );
    let HeroPanel::Featured(featured) = &home_no_live.hero else {
        panic!("expected featured hero: {:?}", home_no_live.hero);
    };
    assert_eq!(featured.app_id, fake_id(1));
    assert!(
        rail(&home_no_live, RailKind::Highlights).is_none(),
        "small-library suppression still hides Highlights when every other title is reachable"
    );
    let kinds: Vec<RailKind> = home_no_live.rails.iter().map(|r| r.kind).collect();
    assert_eq!(kinds, [RailKind::Recent]);
}
