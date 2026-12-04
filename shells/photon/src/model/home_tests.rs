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
    home_page(&HomeInput {
        library,
        highlights,
        history,
        pending,
        can_play: true,
        form: crate::device::Form::Mac,
        notice: None,
        now_ms: NOW_MS,
        live: None,
    })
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
